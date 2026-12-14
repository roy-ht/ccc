# Epic Agent が動いている間のスリープの止め

Mac が何もしない時間の後にスリープすると、Epic Agent も止まる。ccc2 は、Epic Agent が動いている間だけ
macOS に「何もしなくても本体をスリープさせない」と伝え、全部止まったら外す。実装は `crates/ccc2/src/keep_awake.rs`。

## 1. 何を止めるか

| 止めるもの | 使う仕組み | 止めないもの |
|---|---|---|
| 何もしない時間の後の本体のスリープ | IOPMAssertion `PreventUserIdleSystemSleep`（名前 `ccc2: Epic Agent is running (keep awake)`） | ディスプレイの消灯・画面のロック（`PreventUserIdleDisplaySleep` は使わない） |
| App Nap（裏で動く ccc2 が遅くなる） | NSProcessInfo の activity（`NSActivityUserInitiatedAllowingIdleSystemSleep`） | — |

- どちらも ccc2 のプロセスに結び付いている。ccc2 が落ちても・終えても、OS が外す（止めたまま残らない）
- **蓋を閉じたときのスリープは防げない**（macOS の決まり）。蓋を閉じて動かし続けたいときは、外部ディスプレイと電源につなぐ（クラムシェルモード）
- 手で Mac をスリープさせたとき（メニューの「スリープ」）・電池が切れそうなときも防げない

## 2. 「動いている」の決め方

アカウントごとのオーケストレーターが 2 秒ごとに数える。次のすべてに当てはまる Epic Agent が 1 つでもあれば止める（全アカウントで合わせて数える）。

- Epic が **実行中**（要判断・確認待ち〔完了の報告の後〕・待機・完了などは数えない）
- 端末が動いていて、人間が「止める」で止めていない
- エージェントの状態が **作業中**、または返事を終えていても **バックグラウンド処理待ち**（裏の shell・サブエージェント・起き直しの予定など）

数えないもの: 確認待ち（Claude Code の確認の画面）・入力待ち（相談〔ask〕の答えやレビューの結果を待っている間を含む）・止めた・エラー・起動中・Main session。

## 2.1 workspace の使い手（Epic #288）

電源につないでいる間は、アカウントの workspace の使い手（「workspace を使う」の印のある Epic の Agent が動いている間・
「Finder で開く」で人間が開いている間）がいる間も止める（スリープで workspace が強制で閉じないように。[ccc2-workspace.md](ccc2-workspace.md) 6 章）。
電源は `IOPSGetProvidingPowerSourceType` が `AC Power` かで見る。電池のときは workspace の使い手では止めない（Epic Agent の分は今までどおり電源に関わらず止める）。

## 3. 画面

止めている間、ヘッダー（実行基盤・Claude 認証の札の右）に **スリープ防止中 N**（N は動いている Epic Agent と、電源につないでいるときの workspace の使い手の数）が出る。
マウスを重ねると、止めていること・蓋のこと・どのアカウントのどの Epic Agent かが出る。止めていないときは出ない。

## 4. 確かめ方

```sh
pmset -g assertions | grep ccc2
```

- Epic Agent が作業中の間: `pid <番号>(ccc2): … PreventUserIdleSystemSleep named: "ccc2: Epic Agent is running (keep awake)"` が出る
- 全部の Epic Agent が入力待ち・止めた後・ccc2 を終えた後: 何も出ない
- ccc2 の行に `PreventUserIdleDisplaySleep` が無いこと（ディスプレイの消灯を妨げない）も見る
- 偽の claude で流す手順は Project の `.shared/epic-214/check.sh`（架空の Project を作り、手動の Epic を動かして作業中・止めた後・再開・終えた後の `pmset` を出す）

2026-12-07 に確かめた結果: 起動直後 なし → 作業中 あり → 止めた後 なし → もう一度作業中 あり → ccc2 を終えた後 なし。

## 5. テスト

- `keep_awake::tests::only_working_epic_agents_keep_the_mac_awake`（数える・数えない状態）
- `keep_awake::tests::the_hold_is_released_when_no_account_has_busy_agents`（アカウントをまたいで数え、全部無くなったら外す）
- テストでは OS に伝えない（試験のたびにスリープを止めないため）
