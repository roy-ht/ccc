# 403（Please run /login）で止まったエージェントに、促し・指示を届ける

403（`Please run /login · API Error: 403 Forbidden`）で止まった Epic Agent が、自動の促し（Epic #159）にも
Main session の指示（epic_instruct）にも反応せず、人間が画面で話しかけたときだけ再開した件（Epic #215）の、
原因・直したこと・確かめ方をまとめる。促し直しの決まり（待ち時間・回数・設定）は [ccc2-guide.md](ccc2-guide.md) の 2 章。

## 1. 原因

### 1.1 claude は 403 の後、状態を「確認待ち」のままにする

Claude Code（2.1.337 の実行ファイルの JS で確かめた。状態の報告を作る関数）は、回がログインのエラー
（`authentication_failed`・`oauth_org_not_allowed`・`cloud_credential_error`）で終わると、OSC 7501 で
`state=blocked:kind=auth`（msg はエラーの文）を報告し、**次の回が始まるまで出し続ける**。
確認の画面（権限・質問）ではなく、入力欄はふだんどおり使える。打った文で次の回が始まり、`working` に戻る。

### 1.2 ccc2 は「確認待ち」の宛先に送信待ちを届けなかった

自動の促しも epic_instruct も、送信待ち（outbox）に入れ、オーケストレーターが届ける。届ける条件と経路で、
blocked が 2 か所で止められていた。

| 場所 | 直す前の動き |
|---|---|
| `crates/ccc2/src/orchestrator/notify.rs` の `deliver_outbox` | 宛先の状態が `blocked` なら「用意ができていない」として送らない（送信待ちに残す） |
| `crates/herdr-core/src/input.rs` の `send_message`（実行基盤の `terminal.send`） | `blocked` の端末への送信を、`force` が無ければ `blocked` で断る（確認の画面に打ち込んで答えてしまわないため） |

人間が画面で打った文は `terminal.type`（人間の打鍵）で送り、状態を見ないので届いた。これが「人間が話しかけたら再開した」理由。

### 1.3 そのほかの食い違い

- **自動の促しの 2・3 回目が出ない**: 促しは送信待ちに入れた時点で「促した」と記録する（1/3 回目の記録はここで出た）。
  届かないので claude の状態が変わらず、画面を確かめ直すきっかけ（状態の変化）が来ないため、次の 403 を見つけられなかった
- **「権限の確認で止まっています」と出た**: `runtime.rs` の `epic_status` が `kind=auth` を権限の確認と同じに扱い、
  Epic を要判断にして Main と人間に知らせていた。#159 の決まり（一時的な 403 は記録だけで促し直す）と食い違う
- **Main には「指示を送りました」と返った**: epic_instruct は送信待ちに入れるだけで、届いたかは分からない

### 1.4 根拠について

コード（上の表）と、Claude Code の実行ファイルの JS、偽の claude での再現（3 章。直しを戻すと結合テストが落ちる）で確かめた。
実際の件（oute の Epic #213）の ccc2 のログと Task Board の記録（`~/.ccc2/accounts/…`）は、Epic Agent の権限では読めなかった。

## 2. 直したこと

1. **`kind=auth` は確認の画面とみなさない**（判定は `crates/ccc2/src/prompt.rs` の `is_login_error` だけに置く）
   - 配達（`notify.rs` の `takes_input`）: `blocked` でも `kind=auth` なら届ける。Main session への知らせも同じ
   - 実行基盤（herdr-core の `dialog_open`）: `kind=auth` の `blocked` には `force` なしで送れる。権限・質問・画面の確認は今までどおり断る
2. **`kind=auth` で Epic を要判断にしない**（`epic_status`・Main の `alert_main_status`）。認証の扱い（`login.rs` の `scan_auth`）に任せる。
   画面で 403 の文が読めなくても `kind=auth` の報告があれば、その文で同じ扱い（一時的な 403 とみなして促し直す）にする
3. **届いていない入力を知らせる**（`notify.rs` の `notice_late`）: Epic Agent への送信待ちが **2 分**届かなければ、
   理由（端末が動いていない・状態の報告がまだ無い・確認の画面で止まっている〔その中身〕・人間が入力中・送れなかったエラー、
   または ccc2 が送ること自体を止めている〔認証切れでログインを待っている・アカウントの設定の問題・実行基盤につながっていない〕）を
   Epic のやり取りに書き、Main session に知らせる（1 つの入力につき 1 回）。後で届いたら「届けました」を記録に残す（Main には知らせない）。
   人間が止めている宛先は、epic_instruct が返事で伝えているので除く。
   知らせた印は送信待ちの行（outbox 表の `late_noticed_at`。Task Board の版 31）に保存するので、ccc2 を起動し直しても
   同じ入力は 2 回知らせない（Epic #229。前はメモリにしか覚えておらず、起動し直すたびにまた知らせていた）。
   入力が届いた・取り消された・捨てられたら、その行は送信待ちから外れ、印も一緒に効かなくなる。印の列の無い古い保存データも読める（印なしとして扱う）
4. **epic_instruct の返事**を「指示を送信待ちに入れました。Epic Agent が入力を受け付けられるときに届けます（2 分たっても届かなければ、
   理由を Task Board のやり取りで知らせます）。」にした

本物のログインのエラー（くり返し出る）と一時的な切断を区別する #159 の決まりは変えていない（促す回数・待ち時間・諦めた後のログインは同じ）。
直しは実行基盤（ccc2-runtime）にも入っているので、アプリを作り直した後、実行基盤が起動し直すまでは古い動きが残る。

## 3. 確かめ方

### 3.1 テスト

| 何を | どこで |
|---|---|
| 実行基盤の本物の経路で、`kind=permission` には断られ、`kind=auth` には届いて `working` に戻る | `cargo test -p ccc2-rt --test login_error`（偽の claude は Python。`target/debug/ccc2-runtime` を先に作る） |
| herdr-core の送信の判定 | `cargo test -p herdr-core a_send_goes_in_after_a_login_error_but_not_into_a_dialog` |
| 配達の条件・要判断にしない・届いていない入力の選び方と理由 | `cargo test -p ccc2 --bin ccc2 orchestrator::tests::a_login_error`・`late_inputs_to_epic_agents` |
| 知らせは起動し直しても 1 回だけ・古い保存データも読める | `cargo test -p ccc2 --bin ccc2 late_notice_survives_a_restart`・`cargo test -p ccc2-board v30_outbox_reads_without_the_late_notice_mark` |

### 3.2 手で（アプリと偽の claude）

Project の `.shared/epic-215/` に置いた。本物の `~/.ccc2` には触れず、内容はすべて架空。

```sh
cargo build -p ccc2 -p ccc2-mcp -p ccc2-runtime
sh .shared/epic-215/check.sh   # 約 7 分。結果は標準出力（check.log に残した例がある）
```

- 偽の claude（`fake-claude.py`）は回の終わり方を `mode` ファイルで変える（`auth`: 403 の画面と `kind=auth`／`perm`: 権限の確認／`ok`: 終わる）
- A: 促し直しの待ち時間を 5 秒にし、403 をくり返した後に直す → 促しが 3 回届き（1/3・2/3・3/3 の記録）、Epic は実行中のまま
- B: 促し直しの待ち時間を 600 秒にして 403 にし（促しを待っている間。実際の件と同じ場面）、epic_instruct → 指示が届いて再開する
- C: 権限の確認で止め、epic_instruct → 届かず、2 分後に「届いていません（確認の画面で止まっていて…）」が Main 宛てに出る。
  確認が消えると届き、「届けました」が残る
- D: 促し直しを切って（`auth_retry_max` 0）認証切れの扱いにし、epic_instruct → ccc2 が送るのを止めているので届かず、
  2 分後に「届いていません（Claude の認証が切れている…）」がやり取りに出る。ただし認証が切れている間は Main session への知らせも
  止めているので（Main も同じアカウントで動き、送っても失敗するため）、Main に届くのは認証が戻った後。その間は画面の認証の表示で人間が気づく

### 3.3 確かめた結果（2026-12-07・`check.log`）

- A: 403 の後に促しが届き（1/3・2/3 回目）、3 回目の回で直って終わった。Epic は実行中のまま（要判断にならない）
- B: 促しを待っている間の「指示 1」は届いて 403 で止まり、続く「指示 2」も届いて再開した
- C: 「指示 4」は確認の間届かず、2 分後に理由（approve Edit README.md の確認）付きの知らせが Main の端末に届いた。確認が消えると届き、「届けました」が残った
- D: 「指示 6」は届かず、2 分後に理由（認証が切れている）付きの知らせがやり取りに出た
