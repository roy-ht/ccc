# ccc2 のセキュリティ上の振る舞い

ccc2 が macOS の上で何をするかを、セキュリティの担当者（EDR の検知を調べる人）に説明するための資料。
EDR（Endpoint Detection and Response）の検知をきっかけに調べた結果と、ccc2 の振る舞いを真っ当にするために変えたことをまとめる。
方針は「検知を避けるのではなく、要らない操作をやめ、標準のやり方に寄せる。その結果として疑わしく見えないようにする」。
プロセスの名前や場所を偽る、ログや痕跡を消す、といった対策はしない。

## 1. ccc2 とは

- Claude Code（Anthropic の CLI。`claude`）を複数動かし、目標（Epic）ごとに作業させるための macOS のデスクトップアプリ。
  OSS（Apache-2.0）で、ソースは github.com/roy-ht/ccc にある
- バックアップソフトの Carbon Copy Cloner（略称が同じ CCC）とは関係がない
- バンドル ID は `io.github.roy-ht.ccc2`

### 1.1 プロセスの一覧

| プロセス | 実行ファイル | 役割 |
|---|---|---|
| ccc2（GUI） | `ccc2.app/Contents/MacOS/ccc2` | 画面。Task Board（SQLite）を持ち、エージェントの起動・停止を実行基盤に頼む |
| ccc2-runtime（core） | `ccc2.app/Contents/MacOS/ccc2-runtime serve` | 実行基盤。エージェントの端末（擬似端末）を持ち続ける常駐プロセス。アカウントごとに 1 つ。GUI を閉じてもエージェントは動き続ける |
| ccc2-runtime（holder） | `ccc2-runtime hold …` | 端末 1 つにつき 1 つ。擬似端末を開き、その中でエージェントを動かす |
| ccc2 exec | `ccc2 exec --relay … -- claude …` | エージェントの直前に挟まるプロセス。secret を環境変数で渡し、API の中継（127.0.0.1 の TLS）を動かす。claude と同じだけ生きる |
| claude | Claude Code（Anthropic が署名） | エージェント本体。利用者の指示で git・gh・ビルドなどを走らせる |
| ccc2-mcp | `ccc2.app/Contents/MacOS/ccc2-mcp` | claude が MCP サーバーとして起動する。Task Board に報告するための窓口（標準入出力だけで話す） |

親子の関係は `ccc2-runtime serve → ccc2-runtime hold → ccc2 exec → claude → (git など)`。
EDR の画面では、エージェントが走らせたコマンドの親（または祖先）に ccc2-runtime が出る。
ccc2-runtime は端末アプリと同じ立場で、エージェントの中で動くコマンドの中身を決めているのは claude と利用者。

### 1.2 外部との通信

- claude が Anthropic の API と話す。ccc2 は途中に 127.0.0.1 だけで待ち受ける中継を挟み、応答の文章を画面に流す
  （中継の証明書は起動ごとにメモリの中で作る使い捨てのもの。OS のキーチェーンや信頼の設定には入れない。
  claude には `NODE_EXTRA_CA_CERTS` で渡す）
- ccc2 自身は、そのほかの通信をしない（自動更新もしない）

## 2. 検知された振る舞いと原因

（調査は 2026-11 の版のソースで行った）

### 2.1 launchd への登録（「永続化」の印）

- 原因: 取り込んだ実行基盤（herdr-core）の `crates/herdr-core/src/platform/macos_launchd.rs`（3 章の対応で外した）
- 経路: GUI がアカウントの実行基盤を起動する（`ccc2-runtime server start`）→ core を `serve` で起動するとき、
  1. `/tmp/hc-launchd-<pid>-<時刻>-<乱数>/job.plist` に一回限りのジョブ（ラベル `dev.herdr.core.<pid>.<時刻>`、
     `RunAtLoad`、`KeepAlive=false`）を書く
  2. `launchctl bootstrap gui/<uid> job.plist` で登録する
  3. launchd が起動したプロセスが fork・setsid・exec で切り離され、`launchctl bootout` でジョブを外し、plist を消す
  4. 起動のたびに、`launchctl list` で古いジョブを探して外す
- 目的: core を GUI アプリの coalition（macOS がアプリ単位でまとめるプロセスの集まり）の外に出し、
  GUI を閉じてもエージェントが止まらないようにする。ログインのたびに起動する常駐の登録（LaunchAgent）は作っていない
- 疑わしく見えた点: 一時ディレクトリに plist を書いて `launchctl bootstrap` し、fork・setsid で切り離す流れが、
  バックドアの行動パターンと重なる。署名が ad-hoc で、置き場所が標準でない（`dist/`）ことも重なった

### 2.2 キーチェーンへのアクセス（ccc2）

ccc2 の実行ファイルがキーチェーンを開くのは次の 2 つ。

| 何のため | いつ | 何を |
|---|---|---|
| secret（エージェントに環境変数で渡すトークンなど）の保管 | 設定の画面で一覧・登録・削除するとき。エージェントの起動の直前（`ccc2 exec`、割り当てた secret の値を読む）。起動前の確認（名前の一覧だけ）。認証の確認（`claude auth status`。10 分ごと） | 汎用パスワード（サービス名 `ccc2 secret`）。`crates/ccc2-secrets` が Security.framework を直接呼ぶ |
| API の中継の上流の TLS を確かめる | エージェント（Main session・Epic Agent）を起動するたび | OS の信頼する証明書の一覧（`rustls-native-certs` がログインキーチェーンとシステムのキーチェーンを開く） |

- secret をキーチェーンに置くのは、トークンを設定ファイルに平文で書かないため（値はファイルに残さない）
- 変更前は、認証の確認のたびに、割り当てたすべての secret の値を読んでいた

### 2.3 キーチェーンへのアクセス（git の資格情報のヘルパー）

- 経路: エージェント（claude）が端末の中で `git push` / `git fetch` などを走らせる → git が設定された資格情報のヘルパー
  （`git-credential-osxkeychain`）を呼ぶ。祖先に ccc2-runtime が出るのは、ccc2-runtime がエージェントの端末を持つため
- ccc2 自身が走らせる git（worktree の作成・削除、`merge-tree`・`commit-tree`、`status`、`branch --show-current` など）は
  すべてリポジトリの中で完結し、資格情報は要らない
- エージェントの git push は、利用者が頼んだ本来の作業なので、ccc2 は変えない

### 2.4 シェルを介した実行（設定ファイルの読み出し）

- 原因: `crates/ccc2/src/launch.rs` の `import_login_path`（今は `import_login_env`）。ccc2 は起動のたびに
  `$SHELL -l -c 'printf %s "$PATH"'` を走らせ、ログインシェルの PATH を取り込んでいた
  （Finder から起動すると PATH が最小限になり、claude や git が見つからないため）
- ログインシェルは `/etc/zprofile`・`~/.zprofile` などを読み、その中で別のコマンド（`path_helper` など）も走る

### 2.5 署名と置き場所

`just app` で作る `dist/ccc2.app` の状態（変更前）:

| 対象 | Identifier | 署名 | TeamIdentifier | hardened runtime |
|---|---|---|---|---|
| ccc2.app（ccc2） | `io.github.roy-ht.ccc2` | ad-hoc | なし | なし |
| ccc2-runtime | `ccc2-runtime-5555…`（ビルドごとに変わる） | ad-hoc | なし | なし |
| ccc2-mcp | `ccc2-mcp-5555…`（ビルドごとに変わる） | ad-hoc | なし | なし |
| target/debug/ccc2 | `ccc2-<ハッシュ>` | ad-hoc（リンカーの署名） | なし | なし |

- `codesign --force --deep -s -` で署名していた。中のバイナリはファイル名とハッシュから作られた Identifier になる
- 置き場所は、リポジトリの中の `dist/ccc2.app`（または `target/` の中）から直接動かしていた

### 2.6 エージェントの環境で git の設定（user.name・commit.gpgsign）が読まれない

EDR の検知ではないが、同じく「エージェントの環境がログインシェルと違う」問題として調べた。

- 症状: Epic Agent の中で `git config user.name` が空になり、コミット者名が要るテストが落ちた。`commit.gpgsign` も読まれなかった
- 原因: ccc2 は実行基盤（core）の状態と設定の場所を、環境変数 `XDG_STATE_HOME` / `XDG_CONFIG_HOME` をアカウントの
  `rt/` の下に書き換えて渡していた（`crates/ccc2-rt` の `Runtime::env`）。エージェントは core の環境を引き継ぐので、
  エージェントの中でも `XDG_CONFIG_HOME` が `rt/config` になり、git は `~/.config/git/config`（Home Manager などで置く
  利用者の設定）の代わりに `rt/config/git/config`（無い）を読んでいた。`~/.gitconfig` を使わず XDG の場所だけに
  設定を置いている環境で起きる。PATH や git の実行ファイル（Nix など）の違いではない
- 同じ理由で、XDG の場所を使うほかの道具（gh・mise など）も利用者の設定を読めていなかった

## 3. 変えたこと

| 振る舞い | 変えたこと | 理由 |
|---|---|---|
| launchd への登録 | core を launchd のジョブにせず、ほかの Unix と同じく `setsid` で直接切り離して起動する。herdr-core の `macos_launchd.rs` を外した（`crates/herdr-core/CCC2-CHANGES.md`） | 要らない登録をやめる。`launchctl` も一時 plist も使わない。アプリを閉じても、setsid で切り離した子は残ることを確かめた（2.1 の目的は保つ） |
| キーチェーン（API の中継） | 上流の TLS は、キーチェーンを開かずに PEM のファイルで確かめる: `/etc/ssl/cert.pem`（macOS のルート証明書の一覧）と、利用者が ccc2 の設定（`extra_ca_certs`）・`SSL_CERT_FILE`・`NODE_EXTRA_CA_CERTS` で指定したファイル | エージェントを起動するたびにキーチェーンを開いていた。claude（Node）も同梱のルート証明書と `NODE_EXTRA_CA_CERTS` を使うので、信頼する先がそろう |
| キーチェーン（secret） | 認証の確認では、認証に関わる環境変数（`ANTHROPIC_*`・`CLAUDE_*`・`AWS_*`・`GOOGLE_*`・`CLOUD_ML_*`・`VERTEX_*`）に割り当てた secret だけを読む。ほかの secret はエージェントを起動するときにだけ読む | 読む回数を必要な最小限にする。キーチェーン自体は使い続ける（トークンを平文のファイルに置かないため） |
| git の資格情報のヘルパー | ccc2 が自分で走らせる git には `-c credential.helper=` と `GIT_TERMINAL_PROMPT=0` を付ける（`ccc2_stack::local_git`） | ローカルだけで済む操作で、キーチェーンに触れる道を残さない。エージェントが動かす git（push など）は、利用者の設定どおりに動く（変えない） |
| シェルを介した実行 | ログインシェルは残す。ただし、Finder などから起動したとき（`SHLVL` が無い）だけ、GUI の起動のときに 1 回、`$SHELL -l -c 'exec /usr/bin/env -0'` という決まった形で走らせる。端末から起動したときは走らせない。10 秒で応答が無ければあきらめる | エージェントの環境変数（PATH など）を、利用者が端末で使う環境（ログインシェル）と同じにするため。Finder から起動したアプリは launchd の最小限の環境しか持たず、そのままでは claude・git・ビルドの道具が見つからない、または別の版が使われる。`/etc/paths` などから組み立てる方法では、`~/.zprofile` の設定（Nix・mise など）との差が出るため採らなかった。文字列を組み立ててシェルに渡すことはしない |
| 設定で PATH に足すディレクトリ | 利用者が設定（`extra_path`）で指定したディレクトリを、エージェントと ccc2 が走らせる git の PATH の前に置く。シェルは走らせず、設定ファイルを読んで組み立てるだけ | ログインシェルの設定を変えずに、道具の場所を ccc2 にだけ足せるようにするため。足したディレクトリの同じ名前のコマンド（git など）が優先されるのは利用者の選択による |
| 署名 | `just app` は `scripts/sign-app.sh` で署名する。中の実行ファイルに安定した identifier（`io.github.roy-ht.ccc2.runtime`・`io.github.roy-ht.ccc2.mcp`）を付け、hardened runtime を有効にし、中から順に署名する（`--deep` を使わない）。`CCC2_SIGN_IDENTITY` を与えれば、その証明書（Developer ID など）で署名する | ビルドごとに Identifier が変わらないようにし、バンドルとして一貫させる。Developer ID で署名して公証するかは、証明書が要るので別に決める（今は ad-hoc） |
| 実行基盤の場所の渡し方 | core の状態と設定の場所は `HC_STATE_HOME` / `HC_CONFIG_HOME` で渡し、`XDG_*` は書き換えない。この 2 つは端末の中のプログラムに渡さない（herdr-core の `paths.rs`・`platform::program_env`） | エージェントの環境を、利用者のログインシェルと同じにするため（2.6） |
| 置き場所 | `just install` で `~/Applications/ccc2.app` に入れ、そこから起動するのを標準にする | リポジトリの `dist/` や `target/` から直接動かさない |

### 3.1 署名の確かめ（ad-hoc のとき）

`scripts/sign-app.sh` で署名したバンドルを `codesign -dv --verbose=4` で見た結果:

| 対象 | Identifier | flags | Signature |
|---|---|---|---|
| ccc2.app（ccc2） | `io.github.roy-ht.ccc2` | `0x10002(adhoc,runtime)` | adhoc |
| ccc2-runtime | `io.github.roy-ht.ccc2.runtime` | `0x10002(adhoc,runtime)` | adhoc |
| ccc2-mcp | `io.github.roy-ht.ccc2.mcp` | `0x10002(adhoc,runtime)` | adhoc |

`codesign --verify --strict --deep` は「valid on disk / satisfies its Designated Requirement」。
`spctl -a -vv` は、Developer ID の署名が無い（ad-hoc）ので拒否される（Gatekeeper の評価は Apple の公証の確認に通信することがあるため、
ここでは走らせていない）。Developer ID で署名して公証すれば通る。

### 3.2 TLS 検査（会社のプロキシなど）がある環境

API の中継は、OS のキーチェーンにだけ入っている CA を信頼しない。TLS を検査するプロキシがある環境では、
その CA の証明書（PEM）のファイルのパスを、設定ウィンドウの「API の中継が信頼する追加の CA 証明書」
（設定ファイルの `extra_ca_certs`）に足す。中継はそのファイルで上流を確かめ、claude にも同じ CA を渡す。
環境変数 `NODE_EXTRA_CA_CERTS` でも指定できる（Finder から起動するときは、ログインシェル（`~/.zprofile` など）で
export しておけば ccc2 が取り込む）が、設定のほうが起動のしかたに左右されない。

信頼できないときは、中継が claude に次の文を返す（502）:
`ccc2 relay: the upstream TLS certificate is not trusted. If your network inspects TLS (a company proxy), add a PEM file with its CA certificate in ccc2 settings (extra CA certificates), or set NODE_EXTRA_CA_CERTS before starting ccc2 (see docs/ccc2-security.md).`

### 3.3 しないこと

- プロセスの名前・置き場所を偽る、ログや痕跡を消す、検知の規則を調べてすり抜ける、といった対策はしない
- 証明書を勝手に作ったり取得したりしない（Developer ID は人間が決める）

## 4. 変えたあとの振る舞い（セキュリティの担当者向けの要約）

- launchd: ccc2 は launchd にジョブを登録しない（`launchctl` を呼ばない）。ログインのたびに起動する常駐もしない。
  実行基盤（`ccc2-runtime serve`）は GUI から起動され、setsid で切り離されて、GUI を閉じても残る。
  止めるのは ccc2 の画面の操作か `ccc2-runtime server stop`
- キーチェーン: ccc2 が開くのは、利用者が ccc2 の設定で登録した secret（サービス名 `ccc2 secret`）だけ。
  読むのは、エージェントを起動するとき（割り当てた secret）と、認証の確認（10 分ごと。認証に関わる secret だけ）。
  claude 自身も Anthropic の認証情報をキーチェーンに保存・読み出しする（claude の振る舞い）
- git: ccc2 が自分で走らせる git は、資格情報のヘルパーを呼ばない。エージェント（claude）が走らせる git push などは、
  利用者の git の設定どおりに資格情報のヘルパーを呼ぶ（そのときの祖先に ccc2-runtime が出る）
- シェル: GUI の起動のときに 1 回だけ、利用者のログインシェルで環境変数の一覧を取る（Finder から起動したときだけ）。
  エージェントは擬似端末の中で動き、利用者や claude の判断でシェルのコマンドを走らせる（端末アプリと同じ）
- 通信: ccc2 は 127.0.0.1 の中継だけを待ち受ける。外への通信は claude の API 呼び出し（中継を通る）と、エージェントの作業
- 環境変数: エージェントの環境は、利用者のログインシェルの環境と同じ（ccc2 は `XDG_*` などの利用者の場所を書き換えない）。
  そのため、エージェントの git は利用者の設定どおりに動く（コミット者名、`commit.gpgsign` による署名など）
- 署名: 今は ad-hoc（Apple の証明書は無い）。Developer ID で署名・公証すれば、署名が無効という印は消える
