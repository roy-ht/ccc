# アプリを作り直しても生き残るプロセスの調べ（Epic #245）

MCP の gateway は、アプリ（`dist/ccc2.app`）を作り直して起動し直しても古いビルドのまま動き続けていた
（直しは `docs/ccc2-mcp-gateway.md` の 5.1 節）。同じ仕組みで、ほかに GUI を閉じても生き残るプロセスに同じ問題がないかを調べた
（2026-12-09。コードを読んだ結果で、本物では試していない）。

## 1. まとめ

| プロセス | 起動するもの | GUI を閉じた後 | ビルドの違いを見て入れ替えるか | 同じ問題 |
|---|---|---|---|---|
| MCP の gateway | ccc2 自身（`ccc2 gateway serve`） | 動き続ける | **入れ替える**（この Epic） | 直した |
| 実行基盤の core（`ccc2-runtime serve`） | アプリに同梱の `ccc2-runtime` | 動き続ける | **しない**（やり取りの形 generation を見て、合わなければエラーにするだけ） | **ある** |
| 実行基盤の holder（端末を持つ） | core が起動 | 動き続ける | する（core の build_id と比べ、違えば端末が空になったら終わる） | 無い（core が新しくなれば） |
| ccc-ssh の uplink（`gpg-uplink --daemon`） | `ccc-ssh` | 動き続ける | しない（設定の構成だけを比べる） | ある（ただし ccc2 の GUI からは起動しない） |
| ccc-gpg-relay の daemon（リモート） | `ccc-gpg-relay --daemon` | 動き続ける | する（バージョン・protocol・構成を書き、違えば起動し直す） | 無い（バージョンを上げ忘れると入れ替わらない） |
| ghtkn の agent | 外部の `ghtkn` | 動き続ける | — | 対象外（ccc2 のビルドと関係しない） |

使い終わると終わるもの（stdio の MCP の子・署名の git・端末の中のプロセス）は対象外。

## 2. 実行基盤の core（直すかは人間が決める）

- GUI は起動のとき `crates/ccc2-rt/src/lib.rs` の `ensure_started` で、`server.status` に答える core がいれば何もしない。
  その後 `crates/ccc2/src/orchestrator/runtime.rs` で `hello` の generation と使う操作の一覧だけを比べ、合わなければ
  「実行基盤のやり取りの形が合いません」のエラーにして止まる（入れ替えない）
- そのため、generation を変えない直し（実行基盤の中のバグの直しなど）は、アプリを作り直しても core が動き続ける限り効かない
- 入れ替えの手段 `ccc2-runtime server restart`（端末を holder に預けたまま core を起動し直す）はあるが、GUI からは呼んでいない
- 直す案: GUI が `server.status` か `hello` で core の build_id（holder との比較に使っているもの）を受け取り、同梱の `ccc2-runtime` の印と違えば
  `server restart` を呼ぶ。動いている端末（Main session・Epic Agent）を落とさないことを本物で確かめる必要がある

## 3. ccc-ssh の uplink

- `crates/ccc-sshkit/src/relay_uplink.rs` の `ensure_uplink` は状態ファイルの構成（猶予の秒数・転送の一覧）だけを比べ、`ccc-ssh` のビルドは見ない
- ccc2 の GUI（`crates/ccc2`）からは起動していない（`ccc-ssh` を使ったときだけ）。直すなら状態ファイルにビルドの印を足して `matches` で比べる
