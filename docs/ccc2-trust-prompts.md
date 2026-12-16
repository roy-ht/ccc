# Claude Code の信頼の確認と、確認の画面で止まったときの知らせ

Epic Agent が起動の直後に Claude Code の確認の画面で止まり、作業が始まらなかった（Epic #59・#60）。
この文書は、Claude Code がどこで信頼を覚えているか、ccc2 が何を信頼済みにするか、
確認の画面で止まったときにどう気づくかをまとめる。Claude Code 2.1.326 で確かめた。

## 1. 起きたこと

```
Adding a new directory:
 /Users/h.tanaka/mydocs/oute/experiments
 This directory is part of the repository at /Users/h.tanaka/mydocs/oute. ...
 ❯ No, exit / Yes, add it
```

- ccc2 は Project の「共有するディレクトリ」を、Epic Agent の claude に `--add-dir <実体のパス>` で渡している
  （`launch::worker`。worktree の中ではシンボリックリンクなので、作業ディレクトリの外とみなされるため）
- 起動の前の準備（`launch::prepare`）は、作業ディレクトリ（worktree）しか信頼済みにしていなかった
- claude は `--add-dir` のディレクトリが信頼済みでないと、上の確認を出して入力を待つ。この確認の間、claude は状態を報告しない
- ccc2 が画面を確かめていたのは「フォルダを信頼するか」（作業ディレクトリ）の確認だけだったので、見つけられず、誰にも知らせなかった

## 2. Claude Code が信頼を覚える場所

- `$CLAUDE_CONFIG_DIR/.claude.json`（ccc2 では `~/.ccc2/accounts/<ID>/claude/.claude.json`）の
  `projects["<実体のパス>"].hasTrustDialogAccepted`
- 信頼済みかは、そのディレクトリから上へ、git のリポジトリの根までたどって、どこかに `true` があるかで決まる
  （リポジトリの外なら、ルートまでたどる）。リポジトリの根を信頼すると、その中と、ほかの worktree も信頼したことになる
- `--add-dir` の確認で「Yes, add it」と答えても、その起動の間だけで、記録には残らない（毎回聞かれる）
- claude はこのファイルを動いている間も書き換える。書くときは `.claude.json.lock` のディレクトリをロックにして
  （proper-lockfile の形）、ロックを取ってから読み直して書く

## 3. ccc2 が信頼済みにするもの

Epic Agent を起動する前に、次のものだけを信頼済みとして記録する（`launch::trusted_dirs` と `launch::prepare`）。

| もの | 理由 |
| --- | --- |
| 作業ディレクトリ（ccc2 が作る worktree。git でなければ Project のディレクトリ） | 今までどおり |
| 人間が登録した Project のディレクトリ（実体のパス） | 共有するディレクトリがリポジトリの根でたどられたときのため |
| その Project の「共有するディレクトリ」（実体のパス。あるものだけ） | `--add-dir` で渡すもの |

- 人間が登録していない場所は信頼しない。リモートの Project・Project の無い Epic では作業ディレクトリだけ
- 記録するときは claude と同じロックを取り、読み直してから足す（ほかの項目・claude の書き込みを消さない）。
  ロックが 10 秒より古ければ、持ち主がいなくなったものとして消す。15 秒待っても取れなければ起動を止めて理由を出す
- 直すことが無ければ（すでに信頼済みなら）、ロックを取らず、書かない
- 書き直しても、ファイルの権限（本人だけが読める）を引き継ぐ

## 4. 確認の画面で止まったときの知らせ

状態の報告が無い（起動の直後）・入力待ちのエージェント（Epic Agent と Main session）の画面を、ccc2 が確かめる
（報告が無いものは 2 秒ごと、入力待ちは 10 秒ごと。作業中・claude 自身が確認待ちを報告しているものは見ない）。

| 画面 | ccc2 がすること |
| --- | --- |
| 「フォルダを信頼するか」（`Yes, I trust this folder`） | 今までどおり ccc2 が答える（作業ディレクトリは ccc2 が渡したもの） |
| `--add-dir` の信頼（`Adding a new directory:` と `Yes, add it`） | 確認待ちとして知らせる |
| そのほか、`Enter to confirm` と `Esc to cancel` のある確認 | 確認待ちとして知らせる |

- 知らせ方は、claude が権限の確認を報告したときとそろえる（kind が `screen` の「確認待ち」の状態の報告を ccc2 が作り、同じ処理に渡す）
  - Epic Agent: Epic を「要判断」にし、人間に「権限の確認」の通知（macOS・Slack の設定どおり）、Epic のやり取りに
    「Claude Code の確認の画面で止まっています…」を書く。Main の会話の欄にも「Epic Agent の確認」の枠が出る。
    Main session のモデルは起こさない（Epic #300 で変えた。前は起こしていた。`docs/ccc2-epic-prompts-in-main-chat.md`）
  - Main session: 「Main session の確認・質問」の通知
  - 画面: エージェントの状態が「確認待ち」になり、答える欄に「TUI の画面で答えてください」の案内が出る
- 確認が消えたら（人間が答えた）、元の状態に戻し、Epic を実行中に戻す。claude が状態を報告したら、その報告に任せる

## 5. 確かめ方

- 単体テスト: `launch::tests::trusts_only_registered_directories_before_launch`、
  `profile::tests::claude_json_is_written_under_claudes_lock`、`orchestrator::tests::screen_prompts_are_recognized`、
  `orchestrator::tests::screen_prompt_on_epic_agent_is_shown_without_waking_main`
- 本物の claude で（手で動かす。本物の設定は書き換えない）:
  1. 一時のディレクトリ `<T>` に `repo`（`git init`。中に `experiments`）と `work` を作り、
     `<T>/acct/claude/.claude.json` に `{"hasCompletedOnboarding": true, "projects": {"<work の実体のパス>": {"hasTrustDialogAccepted": true}}}` を書く
  2. `CLAUDE_CONFIG_DIR=<T>/acct/claude` で `work` から `claude --add-dir <T>/repo/experiments` を起動すると、確認が出る
  3. `CCC2_TRUST_SELFTEST=<T> cargo test -p ccc2 --bin ccc2 -- --ignored launch::tests::trust_selftest_prepare` で、
     起動の前と同じ記録を書く
  4. もう一度起動すると、確認が出ずに入力欄になる
- Claude Code のバージョンが上がって確認の文が変わったら、`orchestrator::screen_prompt` と上のテストの文を合わせる
