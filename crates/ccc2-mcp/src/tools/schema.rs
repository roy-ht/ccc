//! 道具の一覧と、引数の形（JSON Schema）。

use super::Role;
use ccc2_board::ArtifactKind;
use serde_json::{Value, json};

pub(crate) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

pub fn list(role: &Role) -> Vec<Value> {
    let int = |d: &str| json!({"type": "integer", "description": d});
    let s = |d: &str| json!({"type": "string", "description": d});
    match role {
        Role::Main => vec![
            tool(
                "project_list",
                "Project（作業の対象）の一覧と、それぞれの進行中の Epic の数・設定（追加の指示の有無など）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "project_focus",
                "これからどの Project について作業するかを宣言する（人間の画面に表示される）。依頼を受けたら最初に使う。結果に、その Project の追加の指示（Epic Agent に渡る文）があれば全文が出る。",
                json!({"project": s("Project の名前")}),
                &["project"],
            ),
            tool(
                "thread_post",
                "会話の別の Project の話として書く。返事は入力の頭の札（[Project: X]）の Project の話として出るので、ほかの Project に触れるときはこれで分けて書く（人間の画面では、その Project で絞り込んだ会話に、あなたの発言として出る）。どの Project にも属さない話は、札の無い入力への返事にそのまま書く。",
                json!({
                    "project": s("書く先の Project の名前"),
                    "text": s("本文（Markdown。人間が読む文として書く）"),
                }),
                &["project", "text"],
            ),
            tool(
                "project_create",
                "Project を作る。人間が Project を作るよう頼んだときだけ使う（自分の判断では作らない）。画面の「Project を作る」と同じ検査・既定値で作り（共有するディレクトリ・複製するファイル・片付けで消してよいもの・追加の指示は空、取り込み済みの Epic の自動の片付けは入れる）、作ったのが Main session であることを記録する。作ると対象の Project（project_focus と同じ）になる。名前・ディレクトリが既にある Project と重なるとき、ディレクトリが無いとき（create_dir を付けないとき）、場所がおかしいとき（絶対パスでない・. や .. を含む・ルートやホームそのもの・ccc2 の保存場所の中・ファイル）は、理由を返して作らない。ローカルの Project だけで、リモート（接続先＋ディレクトリ）は作れない（人間に画面で作ってもらう）。",
                json!({
                    "name": s("Project の名前（1〜40 文字。空白と # は使えない。大文字・小文字を区別せず、既にある名前は使えない）"),
                    "dir": s("Project のディレクトリ（ローカルの絶対パス）"),
                    "create_dir": {"type": "boolean", "description": "ディレクトリが無ければ作る（すぐ上のディレクトリは要る）。既定 false（無ければ作らずに断る）。人間が新しく作るよう頼んだときだけ付ける"},
                    "git_init": {"type": "boolean", "description": "git init と最初の（空の）コミットをする。既に git で管理していれば何もしない。既定 false。人間が頼んだときだけ付ける"},
                }),
                &["name", "dir"],
            ),
            tool(
                "board_overview",
                "Task Board の全体（Epic の一覧と状態、要判断、変更スタック）を読む。終わった Epic は既定で新しい 5 件まで（finished で増やせる）。",
                json!({"finished": int("終わった Epic を新しい順に何件まで並べるか（既定 5）")}),
                &[],
            ),
            tool(
                "epic_get",
                "Epic の詳細と、やり取りの履歴を読む。view=full（既定）は全部。完了の報告を確かめるときは view=review（goal・再開の情報・この会話で前に読んだやり取り・Main 自身の書いたものの本文を省き、完了条件ごとの状態と根拠・Task の結果・成果物・新しいやり取りを返す）。",
                json!({
                    "epic_id": int("Epic 番号"),
                    "view": {"type": "string", "enum": ["full", "review"], "description": "full（全部。既定）/ review（完了の確認用の短い形）"},
                }),
                &["epic_id"],
            ),
            tool(
                "epic_create",
                "Project の中に Epic を作り、Epic Agent に割り当てる（ccc2 が自動で起動する）。Epic は専用の git worktree で動く（git で管理していない Project はその場で）。Epic の分け方・まとめ方は決まりごと（rules）に従う。workspace（暗号化した作業の場所）の中のデータを扱う Epic は workspace=true にする（workspace を使う設定のアカウントだけ）。",
                json!({
                    "project": s("Project の名前"),
                    "title": title_schema("短いタイトル"),
                    "goal": s("目的・背景・注意点。Epic Agent への指示になる（複数の依頼をまとめるときは項目ごとに書く）"),
                    "criteria": criteria_schema(),
                    "priority": priority_schema(),
                    "cwd": s("作業ディレクトリ。省略時は Project のディレクトリ。相対パスなら Project のディレクトリから。絶対パスなら Project のディレクトリの中に限る"),
                    "feature": s("当て先（フィーチャーブランチか幹の名前）。worktree の分岐元で、閉じたら ccc2 が自動でここへマージする。人間が「feat/xxx 上で作業して」と言ったら、その名前を渡す（feature_list に無ければ、作ってよいか人間に確かめてから feature_create）。対象ブランチは epic_create のたびに判断して指定する（分からなければ人間に聞く）。省略時は本体の今のブランチ（base=epic:<番号> ならその Epic の当て先）。レビュー待ちのブランチは review_fix=true のときだけ。幹への直接のマージを許さない Project では幹を選べない"),
                    "review_fix": {"type": "boolean", "description": "レビュー待ち（凍結中）のブランチに、レビューの指摘の直しとして当てる（人間がレビューの直しを頼んだときだけ）"},
                    "pr_threads": {"type": "array", "items": {"type": "integer"}, "description": "review_fix のとき、直す対象の PR のスレッドの番号（pr_status・知らせの #。GitHub 連携を入れた Project だけ。省くと未解決のすべて）"},
                    "review_pr": {"type": "integer", "description": "他の人の PR の動作確認とレビューをする Epic にする（PR の番号。人間がレビューを頼んだときだけ。GitHub 連携で「他の人の PR のレビュー」を入れた Project だけ）。ccc2 が PR を取り込んでその先頭で Epic Agent を起動する。feature・base・review_fix とは一緒に使えない。Change は作らず、どこにもマージしない"},
                    "hold": {"type": "boolean", "description": "閉じても自動でマージせず、マージの確認待ちにする（人間が「確かめてからマージしたい」と言ったときだけ）"},
                    "workspace": {"type": "boolean", "description": "アカウントの workspace（暗号化した作業の場所）を使う Epic か。true の Epic の Agent だけが workspace のパスを受け取り読み書きできる。workspace を使う設定のアカウントだけで意味がある"},
                    "base": s("worktree の起点。省略時は当て先の先頭。epic:<番号> でその Epic の成果の上に積む（当て先も受け継ぐ）"),
                    "depends_on": {"type": "array", "items": {"type": "integer"}, "description": "先に完了している必要がある Epic "},
                    "permission_mode": s("claude の権限モード（default / acceptEdits / plan など）。省略時は設定どおり"),
                }),
                &["project", "title", "goal", "criteria"],
            ),
            tool(
                "epic_update",
                "Epic のタイトル・優先度・当て先・hold・workspace を変える。指定しない項目は変えない。当て先はまだ worktree を作っていない Epic だけ変えられる。",
                json!({"epic_id": int("Epic 番号"), "title": title_schema("タイトル"), "priority": priority_schema(),
                       "feature": s("当て先（フィーチャーブランチか幹の名前）"),
                       "review_fix": {"type": "boolean", "description": "feature をレビュー待ちのブランチにするとき、レビューの直しとして当てる"},
                       "hold": {"type": "boolean", "description": "閉じても自動でマージしない（マージの確認待ちにする）"},
                       "workspace": {"type": "boolean", "description": "アカウントの workspace（暗号化した作業の場所）を使う Epic か。true の Epic の Agent だけが workspace のパスを受け取り読み書きできる。workspace を使う設定のアカウントだけで意味がある。起動している Epic Agent には次に起動するときから効く"}}),
                &["epic_id"],
            ),
            tool(
                "criterion_add",
                "Epic に完了条件を足す（Epic Agent にも知らせる）。",
                json!({"epic_id": int("Epic 番号"), "text": s("完了条件")}),
                &["epic_id", "text"],
            ),
            tool(
                "epic_instruct",
                "作業中の Epic Agent に追加の指示を送る。特定の Task についてなら task に「11.3」のように番号を書く。",
                json!({"epic_id": int("Epic 番号"), "text": s("指示"), "task": s("対象の Task（任意。例: 11.3）")}),
                &["epic_id", "text"],
            ),
            tool(
                "epic_close",
                "Epic Agent が完了を報告した Epic を、成果を確認したうえで閉じる。閉じると成果が変更スタックに積まれ、Epic Agent は止まる。Epic は Task がすべて終わったら完了なので、終わっていない Task があれば drop_open_tasks に理由を書いて取り下げないと閉じられない。満たしていない完了条件は、waive に理由を書いて見送らないと閉じられない。Epic Agent の報告に人間が決めること（D1・D2…）が残っていれば、form で人間に確かめ、decisions に 1 件ごとに answer（人間の答え）か waive（範囲の外として見送る理由）を書かないと閉じられない。",
                json!({
                    "epic_id": int("Epic の番号"),
                    "note": s("閉じるときの記録（任意）"),
                    "drop_open_tasks": s("終わっていない Task を取り下げて閉じるときの理由（任意）"),
                    "waive": {
                        "type": "array",
                        "description": "見送る完了条件と理由",
                        "items": {
                            "type": "object",
                            "properties": {"criterion": int("完了条件の番号"), "reason": s("見送る理由")},
                            "required": ["criterion", "reason"],
                        },
                    },
                    "decisions": {
                        "type": "array",
                        "description": "報告に残った人間が決めることへの、人間の答えか見送る理由（1 件ごとにどちらか一方）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "decision": int("人間が決めることの番号（D1 なら 1）"),
                                "answer": s("人間の答え（フォームの番号や answer への言及も可）"),
                                "waive": s("この Epic の範囲の外として見送る理由"),
                            },
                            "required": ["decision"],
                        },
                    },
                }),
                &["epic_id"],
            ),
            tool(
                "epic_reopen",
                "完了した Epic を開き直し、Epic Agent に続きをさせる（前の会話を続ける）。追加の成果は、前の Change がまだ PR になっていなければ同じ Change に、なっていれば新しい Change に積まれる。失敗・中止した Epic には epic_retry を使う。",
                json!({"epic_id": int("Epic の番号"), "reason": s("開き直す理由と、続けてやること")}),
                &["epic_id", "reason"],
            ),
            tool(
                "epic_retry",
                "失敗・中止した Epic をやり直す（人間の画面の「やり直す」と同じ）。同じ Epic 番号・worktree・ブランチのまま待機に戻し、同時に動かせる数に空きがあれば優先度の順に Epic Agent を起こし直す。終わった Task は終わったまま残る。Epic Agent は前の会話を続け（続けられなければ新しく起動し）、最初に止まった箇所（Task の状態・コミット・コミットしていない変更・前の会話やログ・失敗や中止の理由）を調べて、その結果と再開の方針をやり取りに残してから作業を再開する。worktree が片付けられているなど続けられないときは、エラーで理由を返す。",
                json!({"epic_id": int("Epic の番号"), "reason": s("やり直す理由と追加の指示（任意。書けば記録に残り、Epic Agent に渡る）")}),
                &["epic_id"],
            ),
            tool(
                "task_add",
                "Epic に作業（Task）を足す。Epic Agent にも知らせる。",
                json!({
                    "epic_id": int("Epic の番号"),
                    "title": s("短いタイトル"),
                    "detail": s("内容（任意）"),
                    "goal": s("この Task の完了条件（任意。省略したら Epic Agent が決める）"),
                    "covers": covers_schema(),
                }),
                &["epic_id", "title"],
            ),
            tool(
                "epic_cancel",
                "Epic を中止する（Epic Agent も止まる）。",
                json!({"epic_id": int("Epic 番号"), "reason": s("理由")}),
                &["epic_id"],
            ),
            tool(
                "answer",
                "質問や相談（message_id）に答える。人間の質問への答えは Task Board に表示され、Epic Agent の相談への答えはその Epic Agent に届く。",
                json!({"message_id": int("質問・相談のメッセージ番号"), "text": s("答え")}),
                &["message_id", "text"],
            ),
            tool(
                "note",
                "Task Board に記録を残す（人間への報告など）。",
                json!({"text": s("内容"), "epic_id": int("関係する Epic （任意）")}),
                &["text"],
            ),
            tool(
                "change_resolve",
                "衝突・マージの前のテストの失敗で止まっている Epic の成果（Change）の、解消の Epic を作る。ふつうは ccc2 が自動で起こすので、自動で起こさなかったとき（2 回続けて失敗した後など）に、人間の判断を受けてやり直すために使う。当て先の今の先頭の上で元の Change を合わせる途中の worktree を用意し、Epic Agent が直す。終わると元の Change が更新され、ccc2 がもう一度自動でマージする。",
                json!({"change_id": int("Change の番号"), "note": s("Epic Agent への補足（どちらを優先するかなど。任意）")}),
                &["change_id"],
            ),
            tool(
                "change_drop",
                "まだマージしていない Epic の成果（Change。マージ待ち・マージの確認待ち）を取り下げる（理由は必須。Change の Epic のやり取りに記録が残る）。マージしなくなる。人間が「マージしない」と決めた確認待ちのもの、解消できない・要らなくなったものに使う。ブランチは消さない。解消の Epic が進めている Change は取り下げられない。",
                json!({"change_id": int("Change の番号"), "reason": s("取り下げる理由（例: 「Change #5 で同じ内容が取り込み済み」）")}),
                &["change_id", "reason"],
            ),
            tool(
                "worktree_cleanup",
                "worktree を片付ける。epic_id: 終わった Epic の worktree（コミットされていないファイルが残っていても消す。ブランチと Change は残る）。残ったファイルの扱いを決めてから使う。残ったものがビルド結果など再生成できるもので、Project の「片付けで消してよいもの」に無ければ、人間に「今度から自動で片付けますか？」と提案し、承諾されたら project_cleanup で足す。path: ccc2 が知らせた、ccc2 の外の worktree（サブエージェントのものなど）をブランチごと消す（submodule があっても消える）。どの Epic のものか分からないものは、人間に確かめてから使う。どちらも無ければ、ccc2 の外の worktree の一覧を返す。",
                json!({"epic_id": int("Epic 番号"), "path": s("ccc2 の外の worktree の場所（知らせにあるもの）")}),
                &[],
            ),
            tool(
                "project_cleanup",
                "Project の「片付けで消してよいもの」（target/・node_modules/・*.log のような、worktree の中の再生成できる生成物のパターン）を一覧する・足す・消す。終わった Epic の worktree に残ったファイルがすべてこれに当たれば、ccc2 は知らせずに worktree を片付ける。足す・消すのは人間が承諾・指示したときだけ（自分の判断で足さない）。パターン: / で終わるとディレクトリだけ、途中に / が無ければどの深さの名前にも当たる、途中に / があればリポジトリの根から、* と ? が使える。",
                json!({
                    "project": s("Project の名前"),
                    "action": {"type": "string", "enum": ["list", "add", "remove"], "description": "list（一覧）/ add（足す）/ remove（消す）"},
                    "pattern": s("add / remove のときのパターン（例: target/）"),
                }),
                &["project", "action"],
            ),
            tool(
                "review_resolve",
                "Epic Agent のレビュー依頼に、人間の結果を返す。人間がこの会話で結果を言ったときだけ使う（自分の判断で承認しない）。人間は ccc2 の画面からも返せる。",
                json!({
                    "review_id": int("レビュー依頼の番号"),
                    "verdict": {"type": "string", "enum": ["approved", "changes_requested"], "description": "approved（承認）/ changes_requested（直してほしい）"},
                    "comment": s("人間のコメント（直してほしいときは、これか line_comments のどちらかが必須）"),
                    "line_comments": {"type": "array", "description": "Diff のレビューで、人間が行について言ったこと（任意）", "items": {"type": "object", "properties": {
                        "file": s("ファイル（作業ディレクトリからの相対パス）"),
                        "line": int("行（1 始まり）"),
                        "old": {"type": "boolean", "description": "変更前の行なら true（既定は変更後の行）"},
                        "text": s("コメント"),
                    }, "required": ["file", "line", "text"]}},
                }),
                &["review_id", "verdict"],
            ),
            tool(
                "stack_status",
                "マージの状況（Epic の成果の Change。マージ待ち・マージの確認待ち・衝突・待っている理由・解消中の Epic）を読む。既定は片付いていないものだけで、終わったもの（マージ済み・取り下げ）は件数だけ。全部は state=all。ブランチの木は feature_list で読む。",
                json!({
                    "state": s("open（片付いていないもの。既定）/ all（全部）/ 状態の名前（stacked=マージ待ち / held=マージの確認待ち / merged / dropped）"),
                    "limit": int("新しい順に何件まで並べるか（既定は制限なし）"),
                }),
                &[],
            ),
            tool(
                "merge_approve",
                "マージの確認待ち（hold の Epic・移行で止めたもの）の成果を、当て先のブランチへのマージの順番待ちに入れる。人間が会話で「マージして」と言ったときだけ使う（自分の判断で使ってはいけない）。",
                json!({"change_id": int("Change の番号"), "epic_id": int("Epic 番号（その Epic の確認待ちの成果をすべて）")}),
                &[],
            ),
            tool(
                "feature_list",
                "Project の幹とフィーチャーブランチの木（状態・分岐元・分岐の時点・PR・当たっている Epic・片付いていない成果・載せ替えの衝突・「マージされたようです」の印）と、Project の設定（幹・幹への直接のマージ・PR のマージの方式・マージの前のテスト）を読む。既定ではマージ済み・削除のブランチは件数だけ。",
                json!({"project": s("Project の名前（省くと、ブランチを持つすべての Project）"), "all": {"type": "boolean", "description": "マージ済み・取り下げも並べる"}}),
                &[],
            ),
            tool(
                "feature_create",
                "フィーチャーブランチを作る（手元のブランチを分岐元の今の先頭から作る。push はしない）。同じ名前のブランチがすでに手元にあれば、それを管理に入れる。名前は人間に確かめてから作る。レビュー中のブランチの上に次の作業を積むときは、そのブランチを parent にした子として作る。",
                json!({
                    "project": s("Project の名前"),
                    "name": s("ブランチの名前（例: feat/improve-analysis）"),
                    "parent": s("分岐元（幹かフィーチャーブランチの名前。省くと幹）"),
                }),
                &["project", "name"],
            ),
            tool(
                "feature_update",
                "フィーチャーブランチの状態・分岐元を変える・PR を記録する。parent: 分岐元を付け替える（木が間違っているとき。分岐の時点は新しい分岐元との merge-base。ブランチの中身は変えない）。state: forget（git に無いブランチの登録を外す。git に存在しない default ブランチの記録など。子は default の下へ）/ merged（PR がマージされた。手元の分岐元に中身が入っているかを確かめ、上に積んだブランチを載せ替え、残っている Epic・成果を後継へ付け替える）/ abandoned（削除。手元のブランチは消さずに canceled/<元の名前> に名前を変える）/ open（削除したブランチを戻す。人間に頼まれたときだけ。feature には canceled/… の今の名前を書く）。ふつう merged は ccc2 が手元の分岐元を見て自動で確定するので、使うのは、自動で確定できなかったとき（後継のブランチが決まらない）と、人間がマージしたと言ったのにまだ確定していないときだけ。レビュー中（凍結）への切り替えは、ccc2 が PR を作ったときに自動で行うもので、この道具では切り替えない。",
                json!({
                    "project": s("Project の名前"),
                    "feature": s("ブランチの名前"),
                    "state": {"type": "string", "enum": ["merged", "abandoned", "open", "forget"]},
                    "parent": s("新しい分岐元（default ブランチかフィーチャーブランチの名前。任意）"),
                    "pr_url": s("PR の URL（任意）"),
                    "pr_number": int("PR の番号（任意）"),
                    "successor": s("merged のとき: 残っている Epic・成果を付け替える後継のブランチ（省くと、子が 1 つならその子）"),
                    "force": {"type": "boolean", "description": "merged のとき: 手元の分岐元に中身が入っていなくてもマージ済みにする（子は載せ替えない）。人間が決めたときだけ"},
                }),
                &["project", "feature"],
            ),
            tool(
                "feature_migrate",
                "フィーチャーブランチの木を、アカウント共通の印（git の共通のディレクトリの下の .ccc2/shared.json）の仕組みに移す・直す。git に無い default ブランチ・その登録・手元にあるのに削除になっているブランチ・手元のブランチの包含関係から出した分岐元の候補・中身がほかのブランチに入りきっているブランチを一覧にする。apply=false（既定）は計画だけ。人間に見せて承諾を得てから apply=true で行う（行った結果は印に書かれ、ほかのアカウントの ccc2 が取り込む）。",
                json!({"project": s("Project の名前"), "apply": {"type": "boolean", "description": "計画を行う（既定 false = 計画だけ）"}}),
                &["project"],
            ),
            tool(
                "feature_restack",
                "フィーチャーブランチを、分岐元の今の先頭の上に載せ替えるよう頼む（分岐の時点より後のコミットを積み直す。子のブランチも続けて載せ替える）。分岐元が進んだのを取り込みたいときや、載せ替えの衝突の印を消してやり直すときに使う。ccc2 が行い、結果を知らせる。",
                json!({"project": s("Project の名前"), "feature": s("ブランチの名前")}),
                &["project", "feature"],
            ),
        ],
        Role::Worker { .. } => vec![
            tool(
                "my_epic",
                "担当 Epic の内容と、これまでのやり取りを読む。",
                json!({}),
                &[],
            ),
            tool(
                "epic_define",
                "手動の Epic（人間が画面で作った白紙の Epic）だけで使う。人間と話して合意したタイトル・目的（goal）・完了条件を Task Board に書く。人間が合意していない内容を推測で書いてはいけない（書く前に、書く内容を人間に見せて確かめる）。title・goal は書き換え、criteria は足す（指定しない項目は変えない）。完了条件を後から変えたいときも人間と話して決める。",
                json!({
                    "title": title_schema("短いタイトル"),
                    "goal": s("目的・背景・注意点（人間と合意した内容）"),
                    "criteria": {"type": "array", "items": {"type": "string"}, "description": "足す完了条件（確かめられる形で。人間と合意したもの）"},
                }),
                &[],
            ),
            tool(
                "task_add",
                "Epic の中に作業（Task）を足す。番号（#<Epic>.<連番>）が返る。Task は大きめに切る（Epic の中のまとまった成果 1 つにつき 1 Task。目安は数個まで。細かい手順は Task にせず、detail や handoff に書く）。完了条件（goal）は必須。",
                json!({
                    "title": s("短いタイトル"),
                    "detail": s("内容（任意）"),
                    "goal": s("この Task の完了条件（sub goal）。確かめられる形で書く（例: 「x のテストが通る」「docs/y.md に手順がある」）"),
                    "covers": covers_schema(),
                }),
                &["title", "goal"],
            ),
            tool(
                "task_update",
                "Task の状態（todo / doing / waiting / done / dropped）・内容・完了条件・担当・再開の情報を更新する。指定しない項目は変えない。waiting にするときは wait_reason が要る。完了条件のある Task を done にするときは result（完了条件を確かめた結果）が要る。すべての Task が終わったら report_done で報告する。",
                json!({
                    "task": s("Task の番号（例: 3 または 11.3）"),
                    "state": s("todo / doing / waiting / done / dropped"),
                    "wait_reason": s("waiting のとき、何を待っているか"),
                    "assignee": s("担当（サブエージェントの名前など。任意）"),
                    "title": s("タイトル"),
                    "detail": s("内容"),
                    "goal": s("完了条件（sub goal）"),
                    "result": s("完了条件を確かめた結果（done にするとき。どう確かめたか）や、取り下げる理由"),
                    "covers": covers_schema(),
                    "handoff": handoff_schema("この Task を再開するのに必要十分な情報"),
                }),
                &["task"],
            ),
            tool(
                "epic_handoff",
                "Epic を再開するのに必要十分な情報を書き残す。区切りごとに書き直す（指定しない欄は前の内容のまま）。",
                handoff_schema("")["properties"].clone(),
                &[],
            ),
            tool(
                "artifact_add",
                "作ったもの（成果物）を記録する。同じ種類・場所なら説明を書き直す。worktree の中のファイルは worktree を片付けると消えるので、残すものは Project の共有するディレクトリなど本来の場所に置いてから記録する。",
                artifact_props(),
                &["kind", "location"],
            ),
            tool(
                "review_request",
                "Task について人間にレビューを頼む。web: 起動したサービスの URL をブラウザで見てもらう。files: ファイルを見てもらう。diff: ファイルの変更（Diff）を見てもらう。人間は画面の Diff で GitHub の PR のレビューのように行ごとにコメントを付け、承認か修正を求めるを返す（文書・コードの変更が意図どおりか確かめてほしいときに使う）。依頼している間 Task は待ちになり、Main session と人間の画面に知らせる。結果（判断・全体のコメント・diff では行ごとのコメント）は入力として届く。同じ Task で依頼し直すと前の依頼は取り下げになる。",
                json!({
                    "task": s("対象の Task（例: 3 または 11.3）"),
                    "kind": {"type": "string", "enum": ["web", "files", "diff"], "description": "web（URL をブラウザで）/ files（ファイルを）/ diff（ファイルの変更を、行ごとのコメント付きで）"},
                    "url": s("web のとき: 開く URL（http:// か https://。手元のサービスなら http://127.0.0.1:<port>/...）"),
                    "files": {"type": "array", "items": {"type": "string"}, "description": "files / diff のとき: 見てほしいファイル（絶対パスか、作業ディレクトリからの相対パス。diff では消したファイルも入れられる。複数可）"},
                    "since": s("diff のとき（任意）: 差分の起点。last_review（同じ Task で人間が答えた前回の Diff のレビューの時点から。直し直しの依頼で、前回から変えたところだけを見せる）か、コミット。省くと Epic のブランチの分岐元"),
                    "base": s("diff のとき（任意）: since にコミットを書くのと同じ（前からの書き方）"),
                    "head": s("diff のとき（任意）: 差分の終点のコミット。省くと依頼の時点の作業ディレクトリ（コミットしていない変更も含む。ccc2 がコミットに写して固定する）"),
                    "note": s("何を・どう見てほしいか（観点・確かめる手順など）"),
                }),
                &["task", "kind", "note"],
            ),
            tool(
                "change_checkpoint",
                "ここまでの成果を区切りの成果として記録し、当て先のブランチへ先に自動でマージする（長い Epic の途中で、区切りの成果を先に取り込みたいとき）。残りは Epic を閉じたときに別の成果になる。",
                json!({"title": title_schema("この区切りのタイトル（Change の題名になり、衝突の直しの Epic の題名にも入る）")}),
                &["title"],
            ),
            tool(
                "report_progress",
                "進み具合を伝える（Main session には知らせない軽い連絡）。",
                json!({"text": s("内容"), "task": s("関係する Task（任意。例: 3）")}),
                &["text"],
            ),
            tool(
                "report_done",
                "Epic の作業が終わったことを報告する（すべての Task が done か dropped になってから。状態は「確認待ち」になる。閉じるのは Main session）。成果の要約、完了条件ごとの結果（満たしたか・根拠）、詳しい報告のファイルがあればその場所を渡す。成果物もここで記録できる。",
                json!({
                    "summary": s("成果の要約"),
                    "criteria": {
                        "type": "array",
                        "description": "完了条件ごとの結果（見送り済みのもの以外すべて。ただし、covers で覆う Task がすべて done の条件は、書かなければ Task の結果で埋まる）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "criterion": int("完了条件の番号"),
                                "met": {"type": "boolean", "description": "満たしたか"},
                                "note": s("根拠（どう確かめたか・満たせなかった理由）"),
                            },
                            "required": ["criterion", "met", "note"],
                        },
                    },
                    "open_decisions": {
                        "type": "array",
                        "description": "人間が決めること（任意。残っていれば Main session が人間に確かめるまで閉じられない）。次の手の選択・確かめていない直し（コミットした後に試し直していないもの）など、本文や report の中に埋めずにここに 1 件ずつ書く",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["choice", "unverified"], "description": "choice: 人間が決めること（既定）/ unverified: コミットした後に試し直していない直し"},
                                "text": s("何を決めるか（unverified なら、どの直しを何で確かめていないか）"),
                                "options": s("選択肢（任意）"),
                                "recommend": s("推し（任意）"),
                                "refs": s("関わる Task・成果物・コミット（任意）"),
                            },
                            "required": ["text"],
                        },
                    },
                    "artifacts": {"type": "array", "description": "成果物（任意）", "items": artifact_schema()},
                    "result_path": s("詳しい報告のファイル（任意）"),
                }),
                &["summary", "criteria"],
            ),
            tool(
                "report_failed",
                "Epic を続けられないことを報告する。",
                json!({"reason": s("理由")}),
                &["reason"],
            ),
            tool(
                "ask",
                "判断に迷ったことを Main session に相談する。答えは入力として届く。",
                json!({"question": s("相談の内容")}),
                &["question"],
            ),
        ],
    }
}

/// Task が覆う Epic の完了条件の番号の入力欄。
pub(super) fn covers_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "integer"},
        "description": "この Task で満たす Epic の完了条件の番号（任意）。覆う Task がすべて done になると、その条件は Task の結果で満たしたことになる",
    })
}

/// 完了条件のリストの入力欄。
/// Epic の題名の決まり（題名は状態の通知で Slack に送られる。docs/ccc2-notifications.md 1.1）。
pub(crate) const TITLE_RULE: &str = "題名は Slack の通知に出る（社外のサービスに送られる）ので、個人名などの個人情報・顧客の名前（会社名など）・データの中身（顧客のデータや発言、固有の数値など）を入れない。作業の種類と対象の部分（機能・ファイルの種類など）で書く";

/// Epic の題名になる引数（`what` に TITLE_RULE を添える）。
pub(crate) fn title_schema(what: &str) -> Value {
    json!({"type": "string", "description": format!("{what}。{TITLE_RULE}")})
}

pub(crate) fn criteria_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "string"},
        "description": "完了条件（確かめられる形で 1 つ以上。Epic Agent は完了の報告で条件ごとに満たしたかを書く）",
    })
}

pub(super) fn priority_schema() -> Value {
    json!({"type": "string", "enum": ["high", "normal", "low"], "description": "優先度（待機中の Epic は高いものから起動する。省略時は normal）"})
}

pub(super) fn handoff_schema(description: &str) -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "done": s("済んだこと"),
            "next": s("次にやること"),
            "notes": s("注意点（前提・決めたこと・はまりどころ）"),
            "open": s("未解決のこと（相談中・分かっていないこと）"),
        },
    })
}

pub(super) fn artifact_props() -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    json!({
        "kind": {"type": "string", "enum": ArtifactKind::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                 "description": "種類（file / dir / data（生成データ）/ pr / change / url / other）"},
        "location": s("場所（絶対パス・URL など）"),
        "note": s("説明（任意）"),
        "task": s("関係する Task（任意。例: 3）"),
    })
}

pub(super) fn artifact_schema() -> Value {
    json!({"type": "object", "properties": artifact_props(), "required": ["kind", "location"]})
}
