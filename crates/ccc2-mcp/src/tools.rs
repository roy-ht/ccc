use ccc2_board::{
    ArtifactKind, Board, BundleMode, BundleState, Change, CriterionResult, CriterionState, Epic,
    EpicState, Handoff, Message, MessageKind, NewArtifact, NewBundle, NewEpic, NewMessage,
    NewReview, NewTask, Priority, Project, ReviewKind, TaskState,
};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    Main,
    Worker { epic_id: i64 },
}

impl Role {
    pub fn author(&self) -> String {
        match self {
            Role::Main => "main".into(),
            Role::Worker { epic_id } => format!("epic-{epic_id}"),
        }
    }

    pub fn instructions(&self) -> &'static str {
        match self {
            Role::Main => {
                "あなたは ccc2 の Main session（司令塔）です。人間の依頼を目標の単位（Epic）にまとめ、epic_create で Task Board に登録してください。Epic には確かめられる完了条件（criteria）を必ず付けます。\
                 Epic の分け方・まとめ方は決まりごと（rules）に従ってください。作業中の Epic には epic_instruct で指示し、criterion_add で完了条件を足せます。\
                 Epic には Epic Agent が 1 体付き、Epic の中の作業（Task）への分け方と進め方は Epic Agent が決めます。Task はそれぞれ完了条件を持ち、Epic は Task がすべて終わったら完了です。あなたは Epic の管理・Task の状況の確認・指示を受け持ちます。\
                 Epic Agent が完了を報告したら、完了条件ごとの結果と成果を確認して epic_close で閉じてください（閉じると変更スタックに積まれます）。満たしていない条件は、見送る理由を書けば閉じられます。閉じた後でも epic_reopen で開き直せます。失敗・中止した Epic は epic_retry でやり直せます（同じ番号・worktree・ブランチのまま、終わった Task は終わったままで、Epic Agent が止まった箇所を調べてから続けます。新しい Epic を作り直す前に、まずやり直しを考えてください。worktree を片付けた Epic はやり直せません）。\
                 Epic Agent とは直接話さず、Task Board を介してやり取りします。[ccc] で始まる入力は Task Board からの知らせです。\
                 Epic Agent から人間へのレビュー依頼が届いたら、人間に伝えてください（ccc2 の画面に URL・ファイル・Diff へのリンクと、結果を返すボタンが出ています。Diff の依頼は画面の Diff の窓で行ごとにコメントを付けて返せます）。人間がこの会話で結果を言ったときだけ review_resolve で返します（行についての指摘があれば line_comments に入れます）。あなたの判断で承認してはいけません。人間が画面で先に返した依頼は、もう返せません。\
                 変更スタックは片付けておきます。すでに同じ内容が基準のブランチに取り込まれている古い Change や、要らなくなった Change は、change_drop で理由を書いて取り下げてください（ブランチは残ります）。取り込み済みと判定されない古い Change が衝突のまま残ると、後に積んだ Change が統合ツリーに入れず衝突扱いになります。\
                 終わった Epic の worktree にコミットされていないファイルが残ると知らせが来ます。残ったものがビルド結果など再生成できるもの（target/・node_modules/ など）で、Project の「片付けで消してよいもの」に無ければ、人間に「今度からこの Project では自動で片付けますか？」と提案し、承諾されたら project_cleanup で足してください。人間の承諾なしに足してはいけません（消えて困るデータかどうかは人間が決めます）。\
                 作業はすべて Project（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）の中で行います。\
                 依頼を受けたら、まず対象の Project を決めて project_focus で宣言してください（project_list で一覧を見られます）。\
                 人間は「web の #11」（Epic）や「#11.3」（Epic 11 の 3 番目の Task）のように指すことがあります（Epic の番号は Project をまたいだ通し番号）。\
                 どの Project か決められないときは、推測せずに人間に尋ねてください。Project を作るのは人間です（ccc2 の画面で作ります）。"
            }
            Role::Worker { .. } => {
                "あなたは ccc2 の Epic Agent です。my_epic で担当の Epic を確認し、作業してください。\
                 Epic の中の作業は task_add で Task に分け、task_update で状態と再開の情報を更新します。Task は大きめに切ります（Epic の中のまとまった成果 1 つにつき 1 Task。目安は数個までで、細かい手順は Task にしません）。Task には確かめられる完了条件（goal）を必ず付け、Epic の完了条件のどれを満たすか（covers）も書きます。done にするときは、完了条件を確かめた結果（result）を書きます。Epic は Task がすべて終わったら完了です。進め方（サブエージェントで並べるか、順に進めるか）は任せます。\
                 ただし同じ worktree を使うので、並べてよいのは触るファイルが重ならない作業だけです。\
                 区切りでは epic_handoff に、作業を再開するのに必要十分な情報（済んだこと・次にやること・注意点・未解決）を書き残してください。\
                 作ったもの（ファイル・生成データの場所・PR など）は artifact_add で記録します。\
                 人間に見てもらう必要があるとき（指示でレビューを求められたときや、見た目・文章など人間の判断が要るとき）は review_request で依頼します。web で見せるならサービスを 127.0.0.1 でバックグラウンドに起動して URL を、ファイルで見せるならその場所を渡します。既存のファイルへの変更（文書の書き直し・設定の変更など）を「この変更でよいか」見てほしいときは kind=diff で、変えたファイルを渡します（基準は既定で Epic のブランチの分岐元。base / head でコミットの範囲も指定できます）。人間は画面の Diff で行ごとにコメントを付けて、承認か修正を求めるを返します。結果（判断・全体のコメント・行ごとのコメント〔ファイル:行〕）が届いたら、行ごとのコメントに沿って直し、もう一度見てほしければ依頼し直します。結果は入力として届きます。待つ間はほかの Task を進めてよく、web のサービスは結果が届くまで止めないでください。\
                 区切りで report_progress、終わったら report_done（完了条件ごとに満たしたかと根拠を書く。報告するだけで、閉じるのは Main session）、続けられなければ report_failed、判断に迷ったら ask を使ってください。完了条件そのものを変えたいときも ask で相談します。\
                 ただし手動の Epic（my_epic に「種類: 手動の Epic」とある）では、人間の指示を待って人間と対話しながら進め、人間と合意したタイトル・目的・完了条件を epic_define で書きます（推測で書かない）。"
            }
        }
    }
}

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
                "Project（作業の対象）の一覧と、それぞれの進行中の Epic の数を読む。",
                json!({}),
                &[],
            ),
            tool(
                "project_focus",
                "これからどの Project について作業するかを宣言する（人間の画面に表示される）。依頼を受けたら最初に使う。",
                json!({"project": s("Project の名前")}),
                &["project"],
            ),
            tool(
                "board_overview",
                "Task Board の全体（Epic の一覧と状態、要判断、変更スタック）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "epic_get",
                "Epic の詳細と、やり取りの履歴を読む。",
                json!({"epic_id": int("Epic 番号")}),
                &["epic_id"],
            ),
            tool(
                "epic_create",
                "Project の中に Epic を作り、Epic Agent に割り当てる（ccc2 が自動で起動する）。Epic は専用の git worktree で動く（git で管理していない Project はその場で）。Epic の分け方・まとめ方は決まりごと（rules）に従う。",
                json!({
                    "project": s("Project の名前"),
                    "title": s("短いタイトル"),
                    "goal": s("目的・背景・注意点。Epic Agent への指示になる（複数の依頼をまとめるときは項目ごとに書く）"),
                    "criteria": criteria_schema(),
                    "priority": priority_schema(),
                    "cwd": s("作業ディレクトリ。省略時は Project のディレクトリ。相対パスなら Project のディレクトリから。絶対パスなら Project のディレクトリの中に限る"),
                    "base": s("worktree の起点。省略時は作業ディレクトリの HEAD。epic:<番号> でその Epic の成果の上に積む"),
                    "depends_on": {"type": "array", "items": {"type": "integer"}, "description": "先に完了している必要がある Epic "},
                    "permission_mode": s("claude の権限モード（default / acceptEdits / plan など）。省略時は設定どおり"),
                }),
                &["project", "title", "goal", "criteria"],
            ),
            tool(
                "epic_update",
                "Epic のタイトル・優先度を変える。指定しない項目は変えない。",
                json!({"epic_id": int("Epic 番号"), "title": s("タイトル"), "priority": priority_schema()}),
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
                "Epic Agent が完了を報告した Epic を、成果を確認したうえで閉じる。閉じると成果が変更スタックに積まれ、Epic Agent は止まる。Epic は Task がすべて終わったら完了なので、終わっていない Task があれば drop_open_tasks に理由を書いて取り下げないと閉じられない。満たしていない完了条件は、waive に理由を書いて見送らないと閉じられない。",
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
                "変更スタックで衝突した Change の、競合を解消する Epic を作る。統合ツリー（先に積まれた変更を合わせたもの）の上で元の Change を合わせる途中の worktree を用意し、Epic Agent が衝突を直す。終わると元の Change が更新される。",
                json!({"change_id": int("Change の番号"), "note": s("Epic Agent への補足（どちらを優先するかなど。任意）")}),
                &["change_id"],
            ),
            tool(
                "change_drop",
                "変更スタックの Change を取り下げる（理由は必須。Change の Epic のやり取りに記録が残る）。すでに同じ内容が基準のブランチに取り込まれている古い Change（取り込み済みと判定されず衝突のまま残っているものなど）や、要らなくなった Change に使う。取り下げた Change は統合ツリーから外れ、後ろの Change の衝突がそれによるものなら解ける（ccc2 が数秒のうちに統合ツリーを作り直す）。ブランチは消さない。提案中・失敗の Bundle からは外す（空になった Bundle は却下になる）。PR 用ブランチを作った Change・承認済みの Bundle に入っている Change・競合の解消の Epic が進めている Change は取り下げられない。",
                json!({"change_id": int("Change の番号"), "reason": s("取り下げる理由（例: 「Change #5 で同じ内容が取り込み済み」）")}),
                &["change_id", "reason"],
            ),
            tool(
                "worktree_cleanup",
                "終わった Epic の worktree を片付ける（コミットされていないファイルが残っていても消す。ブランチと Change は残る）。残ったファイルの扱いを決めてから使う。残ったものがビルド結果など再生成できるもので、Project の「片付けで消してよいもの」に無ければ、人間に「今度から自動で片付けますか？」と提案し、承諾されたら project_cleanup で足す。",
                json!({"epic_id": int("Epic 番号")}),
                &["epic_id"],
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
                "変更スタック（Epic の成果の Change と、PR・マージの単位の Bundle）と、リポジトリごとの基準のブランチ（worktree の分岐元）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "bundle_retry",
                "失敗した Bundle を、同じ Bundle のまま再挑戦する（新しい Bundle は作らない）。承認待ち（提案中）に戻り、人間がもう一度承認すると作り直す（auto=true の Bundle は承認を待たずに作り直す）。衝突で失敗したときは、先に change_resolve で衝突している Change を解消する（衝突したままの Change を含む Bundle は再挑戦できない）。未コミットの変更で失敗したときは、人間が作業ディレクトリを片付けてから使う。失敗の理由は stack_status で分かる。",
                json!({"bundle_id": int("Bundle の番号")}),
                &["bundle_id"],
            ),
            tool(
                "bundle_propose",
                "Change の組を 1 つの単位（Bundle）として提案する。人間が承認すると、mode=pr なら PR 用のブランチが作られ、mode=merge なら PR を作らずに worktree の分岐元のブランチ（基準のブランチ）へ直接マージされる。どちらにするかは人間の指示に従う（指示が無ければ pr）。人間は承認するときに変えられる。マージで衝突したとき・分岐元のブランチを開いている作業ディレクトリに未コミットの変更があるときは、何も変えずに失敗として知らせが届く（理由は衝突 / 未コミットの変更 / その他で区別される）。直したら bundle_retry で同じ Bundle のまま再挑戦する（新しく提案し直さない）。人間が事前に許可している場合だけ auto=true にしてよい。",
                json!({
                    "repo": s("リポジトリ（stack_status の repo）"),
                    "change_ids": {"type": "array", "items": {"type": "integer"}},
                    "title": s("PR のタイトル（マージのときはマージの commit の見出し）"),
                    "note": s("PR の説明"),
                    "mode": {"type": "string", "enum": ["pr", "merge"], "description": "pr（PR 用ブランチを作る。既定）/ merge（分岐元のブランチへ直接マージする）"},
                    "auto": {"type": "boolean"},
                }),
                &["repo", "change_ids", "title"],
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
                    "title": s("短いタイトル"),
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
                    "base": s("diff のとき（任意）: 比べる基準のコミット。省くと Epic のブランチの分岐元"),
                    "head": s("diff のとき（任意）: 比べる先のコミット。省くと作業ディレクトリの今の中身（コミットしていない変更も含む）"),
                    "note": s("何を・どう見てほしいか（観点・確かめる手順など）"),
                }),
                &["task", "kind", "note"],
            ),
            tool(
                "change_checkpoint",
                "ここまでの成果を、区切りの Change として先に変更スタックに積む（長い Epic の途中で PR にしたいとき）。残りは Epic を閉じたときに別の Change になる。",
                json!({"title": s("この区切りのタイトル")}),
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
fn covers_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "integer"},
        "description": "この Task で満たす Epic の完了条件の番号（任意）。覆う Task がすべて done になると、その条件は Task の結果で満たしたことになる",
    })
}

/// 完了条件のリストの入力欄。
pub(crate) fn criteria_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "string"},
        "description": "完了条件（確かめられる形で 1 つ以上。Epic Agent は完了の報告で条件ごとに満たしたかを書く）",
    })
}

fn priority_schema() -> Value {
    json!({"type": "string", "enum": ["high", "normal", "low"], "description": "優先度（待機中の Epic は高いものから起動する。省略時は normal）"})
}

fn handoff_schema(description: &str) -> Value {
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

fn artifact_props() -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    json!({
        "kind": {"type": "string", "enum": ArtifactKind::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                 "description": "種類（file / dir / data（生成データ）/ pr / change / url / other）"},
        "location": s("場所（絶対パス・URL など）"),
        "note": s("説明（任意）"),
        "task": s("関係する Task（任意。例: 3）"),
    })
}

fn artifact_schema() -> Value {
    json!({"type": "object", "properties": artifact_props(), "required": ["kind", "location"]})
}

/// 完了条件のリスト（1 つ以上）。
pub(crate) fn arg_criteria(args: &Value) -> Result<Vec<String>, String> {
    let list: Vec<String> = args["criteria"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() {
        return Err("criteria（完了条件）を 1 つ以上書いてください".into());
    }
    Ok(list)
}

/// Task が覆う Epic の完了条件の番号（`covers`）。
fn arg_covers(args: &Value) -> Vec<i64> {
    args["covers"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn arg_priority(args: &Value) -> Result<Option<Priority>, String> {
    match args["priority"].as_str().filter(|s| !s.is_empty()) {
        Some(p) => Priority::parse(p)
            .map(Some)
            .ok_or_else(|| format!("priority は high / normal / low のどれかです: {p}")),
        None => Ok(None),
    }
}

/// 再開の情報。指定しない欄は `base` のまま。
fn arg_handoff(v: &Value, base: &Handoff) -> Handoff {
    let f = |k: &str, old: &str| v[k].as_str().map(str::to_string).unwrap_or(old.to_string());
    Handoff {
        done: f("done", &base.done),
        next: f("next", &base.next),
        notes: f("notes", &base.notes),
        open: f("open", &base.open),
    }
}

fn arg_artifact(epic_id: i64, v: &Value, author: &str) -> Result<NewArtifact, String> {
    let kind = arg_str(v, "kind")?;
    let task_seq = match v["task"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(t) => Some(task_seq(epic_id, t)?),
        None => v["task"].as_i64(),
    };
    Ok(NewArtifact {
        epic_id,
        task_seq,
        kind: ArtifactKind::parse(kind).ok_or_else(|| format!("kind が読めません: {kind}"))?,
        location: arg_str(v, "location")?.trim().to_string(),
        note: v["note"].as_str().unwrap_or("").to_string(),
        created_by: author.into(),
    })
}

/// worktree の中で、片付けると消える場所なら注意書き。
fn vanishing_note(board: &Board, epic_id: i64, location: &str) -> Option<String> {
    let e = board.get_epic(epic_id).ok()?;
    let wd = e.workdir.as_deref()?;
    let root = wd.trim_end_matches('/');
    let inside = location == root || location.starts_with(&format!("{root}/"));
    if !inside {
        return None;
    }
    // 共有するディレクトリ（worktree からは本来の場所へのシンボリックリンク）の中なら残る
    let p = std::path::Path::new(location);
    let shared = p
        .ancestors()
        .take_while(|a| a.starts_with(root))
        .any(|a| a.is_symlink());
    if shared {
        return None;
    }
    Some(format!(
        "注意: {location} は worktree の中にあり、worktree を片付けると消えます。残すものは Project の共有するディレクトリなど本来の場所に置いてください。"
    ))
}

/// レビューしてほしいファイル。相対パスは作業ディレクトリから。
/// `must_exist` なら無いファイルは受け付けない（Diff では消したファイルも入れられるが、作業ディレクトリの中に限る）。
fn review_files(epic: &Epic, v: &Value, must_exist: bool) -> Result<Vec<String>, String> {
    let base = std::path::Path::new(epic.effective_dir());
    let mut out = vec![];
    for f in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        let p = base.join(f);
        if must_exist && !p.exists() {
            return Err(format!("ファイルがありません: {}", p.display()));
        }
        if !must_exist
            && (!p.starts_with(base)
                || p.components().any(|c| c == std::path::Component::ParentDir))
        {
            return Err(format!(
                "Diff のファイルは作業ディレクトリの中にしてください: {}",
                p.display()
            ));
        }
        out.push(p.to_string_lossy().into_owned());
    }
    if out.is_empty() {
        return Err("files に見てほしいファイルを 1 つ以上書いてください".into());
    }
    Ok(out)
}

/// review_resolve の line_comments。
fn line_comments(v: &Value) -> Result<Vec<ccc2_board::LineComment>, String> {
    if v.is_null() {
        return Ok(vec![]);
    }
    serde_json::from_value(v.clone()).map_err(|e| {
        format!("line_comments の形が違います（file・line・text と、任意の old）: {e}")
    })
}

/// レビュー依頼 1 件の行（Main session・Epic Agent 向け）。
fn review_line(r: &ccc2_board::Review) -> String {
    let mut s = format!(
        "- レビュー #{} [{}] Task {}（{}）: {} — {}",
        r.id,
        r.state.label(),
        r.task_label(),
        r.kind.label(),
        r.target(),
        ccc2_board::text::flatten(&r.note, 200)
    );
    if !r.response.is_empty() {
        s.push_str(&format!(
            " → {}",
            ccc2_board::text::flatten(&r.response, 200)
        ));
    }
    s.push('\n');
    // 行ごとのコメントは字下げしてすべて並べる（Epic Agent が直すときに見る）
    for l in ccc2_board::line_comments_text(&r.line_comments)
        .lines()
        .skip(1)
    {
        s.push_str(&format!("  {l}\n"));
    }
    s
}

/// 「3」「11.3」「#11.3」を、この Epic の Task の番号にする。
fn task_seq(epic_id: i64, s: &str) -> Result<i64, String> {
    let s = s.trim().trim_start_matches('#');
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    match Board::parse_task_ref(s) {
        Some((e, n)) if e == epic_id => Ok(n),
        Some((e, _)) => Err(format!("#{e}.x は Epic #{epic_id} の Task ではありません")),
        None => Err(format!("Task の番号が読めません: {s}")),
    }
}

pub(crate) fn arg_i64(args: &Value, k: &str) -> Result<i64, String> {
    args[k].as_i64().ok_or_else(|| format!("{k} が必要です"))
}

pub(crate) fn arg_str<'a>(args: &'a Value, k: &str) -> Result<&'a str, String> {
    args[k]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{k} が必要です"))
}

pub(crate) fn e(err: ccc2_board::Error) -> String {
    err.to_string()
}

fn msg(
    board: &Board,
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
    r: Option<String>,
    notify: bool,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: epic,
            kind,
            author: author.into(),
            body: body.into(),
            reference: r,
            notify_main: notify,
        })
        .map_err(e)
}

pub fn call(board: &Board, role: &Role, name: &str, args: &Value) -> Result<String, String> {
    let author = role.author();
    match (role, name) {
        // ---- Main session ----
        (Role::Main, "project_list") => projects(board),
        (Role::Main, "project_focus") => {
            let p = find_project(board, arg_str(args, "project")?)?;
            board.set_main_focus(p.id).map_err(e)?;
            Ok(format!(
                "Project「{}」（{}）を対象にしました。",
                p.name,
                p.location()
            ))
        }
        (Role::Main, "board_overview") => overview(board),
        (Role::Main, "epic_get") => {
            let id = arg_i64(args, "epic_id")?;
            focus_epic(board, id);
            epic_detail(board, id)
        }
        (Role::Main, "epic_create") => {
            let new = NewEpic {
                base: args["base"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                depends_on: args["depends_on"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default(),
                permission_mode: args["permission_mode"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                criteria: arg_criteria(args)?,
                priority: arg_priority(args)?.unwrap_or(Priority::Normal),
                created_by: author,
                ..NewEpic::new(arg_str(args, "title")?, arg_str(args, "goal")?)
            };
            let (t, p) = create_in_project(
                board,
                arg_str(args, "project")?,
                args["cwd"].as_str().unwrap_or(""),
                new,
            )?;
            Ok(if p.is_remote() {
                format!(
                    "{} の Epic #{} を作成しました。リモートでの実行はまだ対応していないため、Epic Agent は起動せず待機のままになります。",
                    p.name, t.id
                )
            } else {
                format!(
                    "{} の Epic #{} を作成しました。ccc2 が Epic Agent を起動します。",
                    p.name, t.id
                )
            })
        }
        (Role::Main, "epic_update") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let mut done = vec![];
            if let Some(title) = args["title"].as_str().filter(|s| !s.trim().is_empty()) {
                board.set_epic_title(t.id, title).map_err(e)?;
                done.push(format!("タイトルを「{}」に", title.trim()));
            }
            if let Some(p) = arg_priority(args)? {
                board.set_epic_priority(t.id, p).map_err(e)?;
                done.push(format!("優先度を{}に", p.label()));
            }
            if done.is_empty() {
                return Err("変える項目（title / priority）がありません".into());
            }
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &format!("{}しました。", done.join("、")),
                None,
                false,
            )?;
            Ok(format!("Epic #{} の{}しました。", t.id, done.join("、")))
        }
        (Role::Main, "criterion_add") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let c = board
                .add_criterion(t.id, arg_str(args, "text")?, &author)
                .map_err(e)?;
            board
                .enqueue(
                    &t.agent_name(),
                    &format!(
                        "[ccc] Main session が完了条件 {}「{}」を足しました。my_epic で確認してください。",
                        c.seq, c.text
                    ),
                )
                .map_err(e)?;
            if t.state == EpicState::Reported {
                board.set_epic_state(t.id, EpicState::Running).map_err(e)?;
            }
            Ok(format!(
                "Epic #{} に完了条件 {} を足し、Epic Agent に知らせました。",
                t.id, c.seq
            ))
        }
        (Role::Main, "epic_instruct") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let text = arg_str(args, "text")?;
            if t.state.is_finished() {
                return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
            }
            let task = match args["task"].as_str().filter(|s| !s.trim().is_empty()) {
                Some(s) => Some(board.get_task(t.id, task_seq(t.id, s)?).map_err(e)?),
                None => None,
            };
            msg(
                board,
                Some(t.id),
                MessageKind::Instruction,
                &author,
                text,
                task.as_ref()
                    .map(|x| format!("task:{}.{}", x.epic_id, x.seq)),
                false,
            )?;
            let about = task
                .as_ref()
                .map(|x| format!("（Task {}「{}」について）", x.label(), x.title))
                .unwrap_or_default();
            board
                .enqueue(
                    &t.agent_name(),
                    &format!("[ccc] Main session からの指示{about}: {text}"),
                )
                .map_err(e)?;
            // 確認待ちの Epic に指示したら、作業に戻す
            if t.state == EpicState::Reported {
                board.set_epic_state(t.id, EpicState::Running).map_err(e)?;
            }
            Ok("指示を送りました。".into())
        }
        (Role::Main, "epic_close") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            if t.state.is_finished() {
                return Err(format!("Epic #{} は既に{}です", t.id, t.state.label()));
            }
            // Epic は Task がすべて終わったら完了。終わっていない Task は、理由を書いて取り下げないと閉じられない
            let open: Vec<ccc2_board::Task> = board
                .list_tasks(t.id)
                .map_err(e)?
                .into_iter()
                .filter(|x| !x.state.is_closed())
                .collect();
            let drop_reason = args["drop_open_tasks"]
                .as_str()
                .map(str::trim)
                .filter(|r| !r.is_empty());
            if !open.is_empty() && drop_reason.is_none() {
                return Err(format!(
                    "終わっていない Task があります: {}。epic_instruct で続けさせるか、drop_open_tasks に理由を書いて取り下げてください。",
                    open.iter()
                        .map(|x| format!("{}「{}」（{}）", x.label(), x.title, x.state.label()))
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
            // 満たしていない完了条件は、見送る理由が要る（理由を先に確かめ、揃っていれば書く）
            let waive: Vec<(i64, String)> = args["waive"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|w| {
                            Some((
                                w["criterion"].as_i64()?,
                                w["reason"].as_str().unwrap_or("").trim().to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let criteria = board.list_criteria(t.id).map_err(e)?;
            if let Some((n, _)) = waive
                .iter()
                .find(|(n, _)| !criteria.iter().any(|c| c.seq == *n))
            {
                return Err(format!("完了条件 {n} はありません"));
            }
            if let Some((n, _)) = waive.iter().find(|(_, r)| r.is_empty()) {
                return Err(format!("完了条件 {n} を見送る理由を書いてください"));
            }
            let unsettled: Vec<String> = criteria
                .iter()
                .filter(|c| !c.settled() && !waive.iter().any(|(n, _)| *n == c.seq))
                .map(|c| format!("{}「{}」（{}）", c.seq, c.text, c.state.label()))
                .collect();
            if !unsettled.is_empty() {
                return Err(format!(
                    "満たしていない完了条件があります: {}。epic_instruct で続けさせるか、waive に理由を書いて見送ってください。",
                    unsettled.join("、")
                ));
            }
            for (n, reason) in &waive {
                board.waive_criterion(t.id, *n, reason).map_err(e)?;
            }
            if let Some(reason) = drop_reason {
                for x in &open {
                    board
                        .update_task(
                            t.id,
                            x.seq,
                            &ccc2_board::TaskUpdate {
                                state: Some(TaskState::Dropped),
                                result: Some(format!("Epic を閉じるときに取り下げ: {reason}")),
                                ..Default::default()
                            },
                        )
                        .map_err(e)?;
                }
            }
            board.set_epic_state(t.id, EpicState::Done).map_err(e)?;
            let mut note = args["note"].as_str().unwrap_or("").trim().to_string();
            for (n, reason) in &waive {
                note.push_str(&format!("（完了条件 {n} を見送り: {reason}）"));
            }
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &format!(
                    "Main session が Epic を閉じました。{note}{}",
                    if open.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "（終わっていない Task {} 件を取り下げました: {}）",
                            open.len(),
                            drop_reason.unwrap_or("")
                        )
                    }
                ),
                None,
                false,
            )?;
            Ok(format!(
                "Epic #{} を閉じました。成果は変更スタックに積まれ、Epic Agent は止まります。",
                t.id
            ))
        }
        (Role::Main, "epic_reopen") => {
            let id = arg_i64(args, "epic_id")?;
            focus_epic(board, id);
            let reason = arg_str(args, "reason")?;
            let t = board.reopen_epic_by(id, &author, reason).map_err(e)?;
            Ok(format!(
                "Epic #{} を開き直しました。ccc2 が Epic Agent を起こし直し、前の会話を続けます。追加の成果は{}。",
                t.id,
                if t.change_round > 0 {
                    "新しい Change として積まれます"
                } else {
                    "前の Change に足されます"
                }
            ))
        }
        (Role::Main, "epic_retry") => {
            let id = arg_i64(args, "epic_id")?;
            focus_epic(board, id);
            let reason = args["reason"].as_str().unwrap_or("");
            let t = board.retry_epic_by(id, &author, reason).map_err(e)?;
            Ok(format!(
                "Epic #{} をやり直します。待機に戻したので、空きができ次第 ccc2 が同じ作業ディレクトリ{}で Epic Agent を起こし直します。終わった Task は終わったままです。Epic Agent は止まった箇所を調べ、その結果と再開の方針をやり取りに残してから続けます。",
                t.id,
                t.branch
                    .as_deref()
                    .map(|b| format!("（ブランチ {b}）"))
                    .unwrap_or_default()
            ))
        }
        (Role::Main, "task_add") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            if t.state.is_finished() {
                return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
            }
            let task = board
                .add_task_with(
                    t.id,
                    &NewTask {
                        title: arg_str(args, "title")?.into(),
                        detail: args["detail"].as_str().unwrap_or("").into(),
                        goal: args["goal"].as_str().unwrap_or("").into(),
                        covers: arg_covers(args),
                        created_by: author.clone(),
                    },
                )
                .map_err(e)?;
            board
                .enqueue(
                    &t.agent_name(),
                    &format!(
                        "[ccc] Main session が Task {}「{}」を足しました。my_epic で確認してください。",
                        task.label(),
                        task.title
                    ),
                )
                .map_err(e)?;
            Ok(format!(
                "Task {} を足し、Epic Agent に知らせました。",
                task.label()
            ))
        }
        (Role::Main, "epic_cancel") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let reason = args["reason"].as_str().unwrap_or("");
            board
                .set_epic_state(t.id, EpicState::Cancelled)
                .map_err(e)?;
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &format!("中止しました。{reason}"),
                None,
                false,
            )?;
            Ok(format!("Epic #{} を中止しました。", t.id))
        }
        (Role::Main, "answer") => {
            let q = board.get_message(arg_i64(args, "message_id")?).map_err(e)?;
            let text = arg_str(args, "text")?;
            msg(
                board,
                q.epic_id,
                MessageKind::Answer,
                &author,
                text,
                Some(format!("msg:{}", q.id)),
                false,
            )?;
            if q.kind == MessageKind::Ask
                && let Some(tid) = q.epic_id
            {
                let t = board.get_epic(tid).map_err(e)?;
                if t.state == EpicState::NeedsDecision {
                    board.set_epic_state(tid, EpicState::Running).map_err(e)?;
                }
                board
                    .enqueue(&t.agent_name(), &format!("[ccc] 相談への答え: {text}"))
                    .map_err(e)?;
            }
            Ok("答えを記録しました。".into())
        }
        (Role::Main, "note") => {
            let epic = args["epic_id"].as_i64();
            msg(
                board,
                epic,
                MessageKind::System,
                &author,
                arg_str(args, "text")?,
                None,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Main, "review_resolve") => {
            let id = arg_i64(args, "review_id")?;
            let approve = match arg_str(args, "verdict")? {
                "approved" => true,
                "changes_requested" => false,
                v => {
                    return Err(format!(
                        "verdict は approved / changes_requested のどちらかです: {v}"
                    ));
                }
            };
            let lines = line_comments(&args["line_comments"])?;
            let r = board
                .resolve_review_with_lines(
                    id,
                    approve,
                    args["comment"].as_str().unwrap_or(""),
                    &lines,
                    &author,
                )
                .map_err(e)?;
            focus_epic(board, r.epic_id);
            Ok(format!(
                "レビュー #{id} の結果（{}）を Epic Agent に届けました。",
                r.state.label()
            ))
        }
        (Role::Main, "stack_status") => stack(board),
        (Role::Main, "change_resolve") => change_resolve(board, args, author),
        (Role::Main, "change_drop") => {
            let id = arg_i64(args, "change_id")?;
            let reason = args["reason"].as_str().unwrap_or("");
            let c = board.drop_change(id, reason, &author).map_err(e)?;
            if let Some(t) = c.epic_id {
                focus_epic(board, t);
            }
            Ok(format!(
                "Change #{id}「{}」を取り下げました（ブランチ {} は残します）。ccc2 が数秒のうちに統合ツリーを作り直し、後ろの Change の衝突が解けたら知らせます。",
                c.title, c.branch
            ))
        }
        (Role::Main, "project_cleanup") => {
            let p = find_project(board, arg_str(args, "project")?)?;
            let action = arg_str(args, "action")?;
            let pattern = || {
                args["pattern"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("{action} には pattern が要ります"))
            };
            let msg = match action {
                "list" => String::new(),
                "add" => {
                    let pat = pattern()?;
                    if board.add_project_cleanup(p.id, pat).map_err(e)? {
                        format!("「{pat}」を足しました。")
                    } else {
                        format!("「{pat}」はすでにあります。")
                    }
                }
                "remove" => {
                    let pat = pattern()?;
                    if board.remove_project_cleanup(p.id, pat).map_err(e)? {
                        format!("「{pat}」を消しました。")
                    } else {
                        return Err(format!(
                            "「{pat}」は Project「{}」の片付けで消してよいものにありません",
                            p.name
                        ));
                    }
                }
                other => {
                    return Err(format!(
                        "action は list / add / remove のどれかです（{other}）"
                    ));
                }
            };
            let p = board.get_project(p.id).map_err(e)?;
            Ok(format!(
                "{msg}Project「{}」の片付けで消してよいもの: {}",
                p.name,
                if p.cleanup.is_empty() {
                    "（なし。残ったファイルはすべて知らせます）".to_string()
                } else {
                    p.cleanup.join(", ")
                }
            ))
        }
        (Role::Main, "worktree_cleanup") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            if !t.state.is_finished() {
                return Err(format!("Epic #{} はまだ{}です", t.id, t.state.label()));
            }
            if t.workdir.is_none() {
                return Err(format!("Epic #{} には worktree がありません", t.id));
            }
            board.set_cleanup_requested(t.id, true).map_err(e)?;
            Ok(format!(
                "Epic #{} の worktree の片付けを頼みました（ccc2 が数秒のうちに消します）。",
                t.id
            ))
        }
        (Role::Main, "bundle_retry") => {
            let b = board
                .retry_bundle(arg_i64(args, "bundle_id")?, &author)
                .map_err(e)?;
            Ok(if b.auto {
                format!(
                    "Bundle #{} を再挑戦にしました。事前の許可があるため、承認を待たずに作り直します。",
                    b.id
                )
            } else {
                format!(
                    "Bundle #{} を承認待ちに戻しました（同じ Bundle のまま再挑戦）。人間が承認すると作り直します。",
                    b.id
                )
            })
        }
        (Role::Main, "bundle_propose") => {
            let b = board
                .propose_bundle(&NewBundle {
                    repo: arg_str(args, "repo")?.into(),
                    title: arg_str(args, "title")?.into(),
                    note: args["note"].as_str().unwrap_or("").into(),
                    change_ids: args["change_ids"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_i64).collect())
                        .unwrap_or_default(),
                    mode: match args["mode"].as_str() {
                        None => BundleMode::Pr,
                        Some(m) => BundleMode::parse(m)
                            .ok_or_else(|| format!("mode は pr か merge です（{m}）"))?,
                    },
                    auto: args["auto"].as_bool().unwrap_or(false),
                    created_by: author,
                })
                .map_err(e)?;
            let what = match b.mode {
                BundleMode::Pr => "PR 用のブランチを作ります",
                BundleMode::Merge => "分岐元のブランチへマージします",
            };
            Ok(if b.auto {
                format!("Bundle #{} を作成しました。承認なしで{what}。", b.id)
            } else {
                format!(
                    "Bundle #{} を提案しました。人間の承認を待ちます（承認されたら{what}）。",
                    b.id
                )
            })
        }

        // ---- Epic Agent ----
        (Role::Worker { epic_id }, "my_epic") => epic_detail(board, *epic_id),
        (Role::Worker { epic_id }, "task_add") => {
            let goal = args["goal"].as_str().unwrap_or("").trim();
            if goal.is_empty() {
                return Err("Task の完了条件（goal）を、確かめられる形で書いてください".into());
            }
            let t = board
                .add_task_with(
                    *epic_id,
                    &NewTask {
                        title: arg_str(args, "title")?.into(),
                        detail: args["detail"].as_str().unwrap_or("").into(),
                        goal: goal.into(),
                        covers: arg_covers(args),
                        created_by: author,
                    },
                )
                .map_err(e)?;
            Ok(format!("Task {} を足しました。", t.label()))
        }
        (Role::Worker { epic_id }, "task_update") => {
            let seq = task_seq(*epic_id, arg_str(args, "task")?)?;
            let state = match args["state"].as_str().filter(|s| !s.is_empty()) {
                Some(s) => Some(TaskState::parse(s).ok_or_else(|| {
                    format!("state は todo / doing / waiting / done / dropped のどれかです: {s}")
                })?),
                None => None,
            };
            let opt = |k: &str| args[k].as_str().map(str::to_string);
            let old = board.get_task(*epic_id, seq).map_err(e)?;
            let handoff = match &args["handoff"] {
                Value::Object(_) => Some(arg_handoff(&args["handoff"], &old.handoff)),
                // 文字列で渡されたら注意点として受け取る
                Value::String(s) => Some(Handoff {
                    notes: s.clone(),
                    ..old.handoff.clone()
                }),
                _ => None,
            };
            let t = board
                .update_task(
                    *epic_id,
                    seq,
                    &ccc2_board::TaskUpdate {
                        state,
                        title: opt("title"),
                        detail: opt("detail"),
                        wait_reason: opt("wait_reason"),
                        assignee: opt("assignee"),
                        handoff,
                        goal: opt("goal"),
                        result: opt("result"),
                        covers: args["covers"].is_array().then(|| arg_covers(args)),
                    },
                )
                .map_err(e)?;
            let mut out = format!("Task {} を更新しました（{}）。", t.label(), t.state.label());
            // 最後の Task が終わったら、完了の報告を促す（Epic は Task がすべて終われば完了）
            if t.state.is_closed() && !old.state.is_closed() {
                let tasks = board.list_tasks(*epic_id).map_err(e)?;
                if tasks.iter().all(|x| x.state.is_closed()) {
                    let auto = board.criteria_from_tasks(*epic_id).map_err(e)?;
                    out.push_str(&format!(
                        "すべての Task が終わりました。仕上げの確認をしたら report_done で報告してください{}。",
                        if auto.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "（完了条件 {} は Task の結果から埋まるので、criteria に書かなくてよい）",
                                auto.iter()
                                    .map(|c| c.seq.to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        }
                    ));
                }
            }
            Ok(out)
        }
        (Role::Worker { epic_id }, "epic_handoff") => {
            let old = board.get_epic(*epic_id).map_err(e)?.handoff;
            let mut h = arg_handoff(args, &old);
            // 古い書き方（text だけ）も受け取る
            if let Some(t) = args["text"].as_str() {
                h.notes = t.to_string();
            }
            if h == old {
                return Err("done / next / notes / open のどれかを書いてください".into());
            }
            board.set_epic_handoff(*epic_id, &h).map_err(e)?;
            Ok("再開のための情報を書き残しました。".into())
        }
        (Role::Worker { epic_id }, "artifact_add") => {
            let a = board
                .add_artifact(&arg_artifact(*epic_id, args, &author)?)
                .map_err(e)?;
            let mut out = format!("成果物「{}」を記録しました。", a.location);
            if let Some(n) = vanishing_note(board, *epic_id, &a.location) {
                out.push_str(&n);
            }
            Ok(out)
        }
        (Role::Worker { epic_id }, "review_request") => {
            let seq = task_seq(*epic_id, arg_str(args, "task")?)?;
            let kind = arg_str(args, "kind")?;
            let kind = ReviewKind::parse(kind)
                .ok_or_else(|| format!("kind は web / files のどちらかです: {kind}"))?;
            let epic = board.get_epic(*epic_id).map_err(e)?;
            let files = match kind {
                ReviewKind::Files => review_files(&epic, &args["files"], true)?,
                ReviewKind::Diff => review_files(&epic, &args["files"], false)?,
                ReviewKind::Web => vec![],
            };
            let opt = |k: &str| {
                args[k]
                    .as_str()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
            };
            let (base, head) = match kind {
                ReviewKind::Diff => {
                    let base = opt("base").or_else(|| epic.base_rev.clone()).ok_or(
                        "Epic のブランチの分岐元が分かりません。base で比べる基準のコミットを指定してください",
                    )?;
                    (Some(base), opt("head"))
                }
                _ => (None, None),
            };
            let r = board
                .request_review(&NewReview {
                    epic_id: *epic_id,
                    task_seq: seq,
                    kind,
                    url: args["url"].as_str().map(str::to_string),
                    files,
                    note: arg_str(args, "note")?.to_string(),
                    created_by: author,
                    base,
                    head,
                })
                .map_err(e)?;
            Ok(format!(
                "レビュー #{} を依頼しました（Task {} は待ちになります）。結果は入力として届きます。待つ間はほかの Task を進めてかまいません。{}",
                r.id,
                r.task_label(),
                match r.kind {
                    ReviewKind::Web => "web のサービスは結果が届くまで止めないでください。",
                    ReviewKind::Diff =>
                        "結果には行ごとのコメント（ファイル:行）が付くことがあります。",
                    ReviewKind::Files => "",
                }
            ))
        }
        (Role::Worker { epic_id }, "change_checkpoint") => {
            board
                .request_checkpoint(*epic_id, arg_str(args, "title")?)
                .map_err(e)?;
            Ok("区切りの Change を積むよう ccc2 に頼みました（未コミットの変更もコミットします）。".into())
        }
        (Role::Worker { epic_id }, "report_progress") => {
            let r = match args["task"].as_str().filter(|s| !s.trim().is_empty()) {
                Some(t) => Some(format!("task:{epic_id}.{}", task_seq(*epic_id, t)?)),
                None => None,
            };
            msg(
                board,
                Some(*epic_id),
                MessageKind::Progress,
                &author,
                arg_str(args, "text")?,
                r,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Worker { epic_id }, "epic_define") => {
            let t = board.get_epic(*epic_id).map_err(e)?;
            if !t.manual {
                return Err(
                    "epic_define は手動の Epic だけで使えます。完了条件を変えたいときは ask で Main session に相談してください。"
                        .into(),
                );
            }
            if t.state.is_finished() {
                return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
            }
            let mut done = vec![];
            if let Some(title) = args["title"].as_str().filter(|x| !x.trim().is_empty()) {
                board.set_epic_title(t.id, title).map_err(e)?;
                done.push(format!("タイトル「{}」", title.trim()));
            }
            if let Some(goal) = args["goal"].as_str().filter(|x| !x.trim().is_empty()) {
                board.set_epic_goal(t.id, goal).map_err(e)?;
                done.push("目的".to_string());
            }
            let criteria: Vec<String> = args["criteria"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for c in &criteria {
                let c = board.add_criterion(t.id, c, &author).map_err(e)?;
                done.push(format!("完了条件 {}「{}」", c.seq, c.text));
            }
            if done.is_empty() {
                return Err("書く項目（title / goal / criteria）がありません".into());
            }
            let body = format!("人間と決めた内容を書きました: {}", done.join("、"));
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &body,
                None,
                false,
            )?;
            Ok(format!("{body}。"))
        }
        (Role::Worker { epic_id }, "report_done") => {
            let summary = arg_str(args, "summary")?;
            let path = args["result_path"].as_str().filter(|s| !s.is_empty());
            let open: Vec<String> = board
                .list_tasks(*epic_id)
                .map_err(e)?
                .iter()
                .filter(|t| !t.state.is_closed())
                .map(|t| t.label())
                .collect();
            if !open.is_empty() {
                return Err(format!(
                    "終わっていない Task があります: {}。task_update で done か dropped にしてから報告してください。",
                    open.join(", ")
                ));
            }
            // 手動の Epic は、人間と決めたタイトル・目的・完了条件が無いまま完了にしない
            // （Main session が確かめる基準と、変更スタックの Change の名前になるため）
            let t = board.get_epic(*epic_id).map_err(e)?;
            if t.manual {
                let missing = manual_missing(board, &t)?;
                if !missing.is_empty() {
                    return Err(format!(
                        "手動の Epic の{}がまだありません。人間と話して決め、epic_define で書いてから報告してください。",
                        missing.join("・")
                    ));
                }
            }
            let mut results: Vec<CriterionResult> = args["criteria"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|r| {
                            Some(CriterionResult {
                                seq: r["criterion"].as_i64()?,
                                met: r["met"].as_bool().unwrap_or(false),
                                note: r["note"].as_str().unwrap_or("").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // 書かれていない完了条件は、それを覆う Task の結果で埋める
            for r in board.criteria_from_tasks(*epic_id).map_err(e)? {
                if !results.iter().any(|x| x.seq == r.seq) {
                    results.push(r);
                }
            }
            let artifacts: Vec<NewArtifact> = args["artifacts"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|v| arg_artifact(*epic_id, v, &author))
                        .collect::<Result<_, _>>()
                })
                .transpose()?
                .unwrap_or_default();
            board.report_criteria(*epic_id, &results).map_err(e)?;
            let mut warn = vec![];
            for a in &artifacts {
                board.add_artifact(a).map_err(e)?;
                warn.extend(vanishing_note(board, *epic_id, &a.location));
            }
            board.set_epic_result(*epic_id, summary, path).map_err(e)?;
            board
                .set_epic_state(*epic_id, EpicState::Reported)
                .map_err(e)?;
            let criteria = board.list_criteria(*epic_id).map_err(e)?;
            let unmet = criteria
                .iter()
                .filter(|c| c.state == CriterionState::Unmet)
                .count();
            let mut body = match path {
                Some(p) => format!("{summary}\n（詳細: {p}）"),
                None => summary.to_string(),
            };
            if !criteria.is_empty() {
                body.push_str(&format!(
                    "\n完了条件: {}/{} を満たした{}",
                    criteria.iter().filter(|c| c.settled()).count(),
                    criteria.len(),
                    if unmet > 0 {
                        format!("（満たしていないもの {unmet} 件）")
                    } else {
                        String::new()
                    }
                ));
            }
            msg(
                board,
                Some(*epic_id),
                MessageKind::Report,
                &author,
                &body,
                None,
                true,
            )?;
            let mut out = String::from(
                "完了を報告しました。Main session が確認して閉じます。追加の指示が来たら続けてください。",
            );
            for w in warn {
                out.push_str(&w);
            }
            Ok(out)
        }
        (Role::Worker { epic_id }, "report_failed") => {
            let reason = arg_str(args, "reason")?;
            board.set_epic_result(*epic_id, reason, None).map_err(e)?;
            board
                .set_epic_state(*epic_id, EpicState::Failed)
                .map_err(e)?;
            msg(
                board,
                Some(*epic_id),
                MessageKind::Failure,
                &author,
                reason,
                None,
                true,
            )?;
            Ok("失敗を報告しました。".into())
        }
        (Role::Worker { epic_id }, "ask") => {
            let q = msg(
                board,
                Some(*epic_id),
                MessageKind::Ask,
                &author,
                arg_str(args, "question")?,
                None,
                true,
            )?;
            board
                .set_epic_state(*epic_id, EpicState::NeedsDecision)
                .map_err(e)?;
            Ok(format!(
                "相談 #{} を送りました。答えは入力として届きます。それまで待ってください。",
                q.id
            ))
        }
        _ => Err(format!("この役割では使えない道具です: {name}")),
    }
}

pub(crate) fn find_project(board: &Board, name: &str) -> Result<Project, String> {
    board.find_project(name).map_err(|_| {
        let names: Vec<String> = board
            .list_projects()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name)
            .collect();
        if names.is_empty() {
            format!(
                "Project「{name}」はありません。Project がまだ 1 つもないので、ccc2 の画面で作るよう人間に頼んでください。"
            )
        } else {
            format!(
                "Project「{name}」はありません。あるのは {} です。",
                names.join(", ")
            )
        }
    })
}

/// 衝突した Change の競合を解消する Epic を作る。元の Change の Epic と同じ Project に作る。
fn change_resolve(board: &Board, args: &Value, author: String) -> Result<String, String> {
    let c = board.get_change(arg_i64(args, "change_id")?).map_err(e)?;
    if c.conflict.is_none() {
        return Err(format!("Change #{} は衝突していません", c.id));
    }
    let orig = c
        .epic_id
        .and_then(|t| board.get_epic(t).ok())
        .ok_or_else(|| format!("Change #{} の Epic が見つかりません", c.id))?;
    let project = orig
        .project_id
        .and_then(|p| board.get_project(p).ok())
        .ok_or_else(|| format!("Epic #{} は Project に属していません", orig.id))?;
    let base = format!("resolve:{}", c.id);
    if let Some(t) = board
        .list_epics()
        .map_err(e)?
        .into_iter()
        .find(|t| t.base.as_deref() == Some(base.as_str()) && !t.state.is_finished())
    {
        return Err(format!(
            "Change #{} の競合の解消は、Epic #{} が進めています",
            c.id, t.id
        ));
    }
    let note = args["note"].as_str().unwrap_or("").trim();
    let goal = format!(
        "変更スタックの Change #{}「{}」（Epic #{} の成果）が、先に積まれた変更と衝突しました（{}）。\n\
         この worktree は統合ツリー（先に積まれた変更を合わせたもの）から作ってあり、Change #{} の変更を合わせる途中（git merge の途中）です。\n\
         衝突を解消して、両方の変更の意図が生きるようにしてください。終わったら git commit でコミットして report_done で報告してください。\n\
         どちらの変更を優先するかなど、意味の判断が要るときは ask で相談してください。{}",
        c.id,
        c.title,
        orig.id,
        c.conflict.as_deref().unwrap_or(""),
        c.id,
        if note.is_empty() {
            String::new()
        } else {
            format!("\n\n補足: {note}")
        }
    );
    let new = NewEpic {
        base: Some(base),
        cwd: orig.cwd.clone(),
        criteria: vec![
            "衝突しているファイルがすべて解消され、両方の変更の意図が生きている".into(),
            "解消した結果をコミットしてある".into(),
        ],
        created_by: author,
        ..NewEpic::new(format!("Change #{} の競合を解消: {}", c.id, c.title), goal)
    };
    let (t, _) = create_in_project(board, &project.name, &orig.cwd, new)?;
    Ok(format!(
        "{} の Epic #{} として、Change #{} の競合の解消を始めます。終わると Change #{} が更新されます。",
        project.name, t.id, c.id, c.id
    ))
}

/// Project の中に Epic を作り、その Project を Main session の対象にする。
/// 接続先・作業ディレクトリ（`cwd` は Project の中の相対・絶対パス。空なら Project のディレクトリ）・
/// Project は、ここで Project から決める。
pub(crate) fn create_in_project(
    board: &Board,
    project: &str,
    cwd: &str,
    new: NewEpic,
) -> Result<(Epic, Project), String> {
    let p = find_project(board, project)?;
    let new = NewEpic {
        machine: p.host.clone(),
        cwd: resolve_cwd(&p, cwd)?,
        project_id: Some(p.id),
        ..new
    };
    let t = board.create_epic(&new).map_err(e)?;
    let _ = board.set_main_focus(p.id);
    Ok((t, p))
}

/// Epic の作業ディレクトリを Project のディレクトリから決める。
pub(crate) fn resolve_cwd(p: &Project, cwd: &str) -> Result<String, String> {
    let cwd = cwd.trim();
    let base = p.dir.trim_end_matches('/');
    if cwd.is_empty() || cwd == "." {
        return Ok(p.dir.clone());
    }
    if cwd.starts_with('/') || cwd.starts_with('~') {
        let inside = cwd == base || cwd.starts_with(&format!("{base}/"));
        if !inside {
            return Err(format!(
                "cwd {cwd} は Project「{}」のディレクトリ（{}）の外です",
                p.name, p.dir
            ));
        }
        return Ok(cwd.to_string());
    }
    if cwd.split('/').any(|c| c == "..") {
        return Err("cwd に .. は使えません".into());
    }
    Ok(format!("{base}/{cwd}"))
}

/// Epic に触ったら、その Project を Main session の対象にする。
fn focus_epic(board: &Board, epic_id: i64) {
    if let Ok(Epic {
        project_id: Some(p),
        ..
    }) = board.get_epic(epic_id)
    {
        let _ = board.set_main_focus(p);
    }
}

fn project_name(board: &Board, t: &Epic) -> String {
    t.project_id
        .and_then(|p| board.get_project(p).ok())
        .map(|p| p.name)
        .unwrap_or_else(|| "（Project なし）".into())
}

fn projects(board: &Board) -> Result<String, String> {
    let ps = board.list_projects().map_err(e)?;
    if ps.is_empty() {
        return Ok("Project はまだありません。ccc2 の画面で作るよう人間に頼んでください。".into());
    }
    let epics = board.list_epics().map_err(e)?;
    let focus = board.main_focus().map_err(e)?.map(|(p, _)| p.id);
    let mut out = String::from("## Project\n");
    for p in ps {
        let active = epics
            .iter()
            .filter(|t| t.project_id == Some(p.id) && !t.state.is_finished())
            .count();
        out.push_str(&format!(
            "- {}{}: {}（{}、進行中の Epic {active} 件）\n",
            p.name,
            if focus == Some(p.id) {
                "（今の対象）"
            } else {
                ""
            },
            p.location(),
            if p.is_remote() {
                "リモート・実行は未対応"
            } else {
                "ローカル"
            }
        ));
        if !p.shared.is_empty() {
            out.push_str(&format!(
                "  - 共有するディレクトリ（生成物の出力先。worktree から本来の場所につながる）: {}\n",
                p.shared.join(", ")
            ));
        }
        if !p.copied.is_empty() {
            out.push_str(&format!(
                "  - 複製するファイル（worktree に複製する）: {}\n",
                p.copied.join(", ")
            ));
        }
        if !p.cleanup.is_empty() {
            out.push_str(&format!(
                "  - 片付けで消してよいもの（worktree に残っても知らせずに片付ける）: {}\n",
                p.cleanup.join(", ")
            ));
        }
    }
    Ok(out)
}

pub(crate) fn overview(board: &Board) -> Result<String, String> {
    let epics = board.list_epics().map_err(e)?;
    let mut out = String::new();
    if let Some((p, _)) = board.main_focus().map_err(e)? {
        out.push_str(&format!(
            "今の対象の Project: {}（{}）\n\n",
            p.name,
            p.location()
        ));
    }
    let active: Vec<_> = epics.iter().filter(|t| !t.state.is_finished()).collect();
    out.push_str(&format!("## 進行中の Epic （{} 件）\n", active.len()));
    for t in &active {
        let tasks = board.list_tasks(t.id).map_err(e)?;
        let done = tasks.iter().filter(|x| x.state.is_closed()).count();
        let criteria = board.list_criteria(t.id).map_err(e)?;
        let met = criteria.iter().filter(|c| c.settled()).count();
        out.push_str(&format!(
            "- {} #{} [{}] {}{}（Task {done}/{}、完了条件 {met}/{}、{}）\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            if t.manual {
                format!("[手動] {}", t.display_title())
            } else {
                t.title.clone()
            },
            if t.priority == Priority::Normal {
                String::new()
            } else {
                format!("（優先度 {}）", t.priority.label())
            },
            tasks.len(),
            criteria.len(),
            t.effective_dir()
        ));
    }
    let finished: Vec<_> = epics
        .iter()
        .filter(|t| t.state.is_finished())
        .take(20)
        .collect();
    out.push_str("\n## 終わった Epic （新しい順に最大 20 件）\n");
    for t in &finished {
        let s = t
            .summary
            .as_deref()
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("");
        out.push_str(&format!(
            "- {} #{} [{}] {} — {}\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            t.display_title(),
            s
        ));
    }
    let reviews = board.open_reviews().map_err(e)?;
    if !reviews.is_empty() {
        out.push_str("\n## 人間のレビュー待ち\n");
        for r in &reviews {
            out.push_str(&review_line(r));
        }
    }
    let pending = board.pending_main_notifications().map_err(e)?;
    if !pending.is_empty() {
        out.push_str("\n## まだ知らせていない報告・相談\n");
        for m in pending {
            let epic = m.epic_id.map(|t| format!(" epic #{t}")).unwrap_or_default();
            out.push_str(&format!(
                "- msg #{} [{}]{epic}: {}\n",
                m.id,
                m.kind.label(),
                ccc2_board::text::first_line(&m.body, 80)
            ));
        }
    }
    let changes = board.list_changes().map_err(e)?;
    out.push_str(&format!(
        "\n## 変更スタック: 片付いていない Change {} 件（積み上げ中・PR 準備済み。詳細は stack_status）\n",
        ccc2_board::count_open_changes(&changes)
    ));
    Ok(out)
}

/// 手動の Epic で、完了を報告する前に決まっていないもの（タイトル・目的・完了条件）。
fn manual_missing(board: &Board, t: &Epic) -> Result<Vec<&'static str>, String> {
    let mut out = vec![];
    if t.title.trim().is_empty() {
        out.push("タイトル");
    }
    if t.goal.trim().is_empty() {
        out.push("目的（goal）");
    }
    if board.list_criteria(t.id).map_err(e)?.is_empty() {
        out.push("完了条件");
    }
    Ok(out)
}

pub(crate) fn epic_detail(board: &Board, id: i64) -> Result<String, String> {
    let t = board.get_epic(id).map_err(e)?;
    let mut out = format!(
        "# Epic #{} {}\n- Project: {}\n- 状態: {}\n- 優先度: {}\n- 作業ディレクトリ: {}{}\n- 担当: {}\n",
        t.id,
        t.display_title(),
        project_name(board, &t),
        t.state.label(),
        t.priority.label(),
        t.effective_dir(),
        t.machine
            .as_deref()
            .map(|h| format!("（接続先 {h}）"))
            .unwrap_or_default(),
        t.agent.as_deref().unwrap_or("（未起動）")
    );
    if let Some(b) = &t.branch {
        out.push_str(&format!("- ブランチ: {b}\n"));
    }
    if t.manual {
        out.push_str("- 種類: 手動の Epic（人間が画面で作った。Epic Agent が人間と対話して目的・完了条件を決め、epic_define で書く）\n");
    }
    if !t.depends_on.is_empty() {
        out.push_str(&format!("- 依存: {:?}\n", t.depends_on));
    }
    if let Some(o) = &t.origin {
        out.push_str(&format!(
            "- 出どころ: アカウント {}{} からの依頼（link #{}）\n",
            o.account,
            o.epic_id.map(|n| format!(" の #{n}")).unwrap_or_default(),
            o.link_id
        ));
    }
    if let Some(u) = board.usage_by_epic().map_err(e)?.get(&t.id) {
        out.push_str(&format!(
            "- 利用量: ${:.2}・{} 分（起動 {} 回）\n",
            u.cost_usd,
            u.duration_ms / 60_000,
            u.runs
        ));
    }
    out.push_str(&format!("\n## 目的\n{}\n", t.goal));
    let criteria = board.list_criteria(id).map_err(e)?;
    if !criteria.is_empty() {
        out.push_str("\n## 完了条件\n");
        for c in &criteria {
            out.push_str(&format!("- {}. [{}] {}", c.seq, c.state.label(), c.text));
            if !c.note.is_empty() {
                out.push_str(&format!(" — {}", c.note.replace('\n', " ")));
            }
            out.push('\n');
        }
    }
    if let Some(s) = &t.summary {
        out.push_str(&format!("\n## 結果\n{s}\n"));
    }
    let tasks = board.list_tasks(id).map_err(e)?;
    out.push_str(&format!("\n## Task（{} 件）\n", tasks.len()));
    for x in &tasks {
        out.push_str(&format!(
            "- {} [{}] {}",
            x.label(),
            x.state.label(),
            x.title
        ));
        if !x.assignee.is_empty() {
            out.push_str(&format!("（担当 {}）", x.assignee));
        }
        out.push('\n');
        if !x.wait_reason.is_empty() {
            out.push_str(&format!("  - 待っているもの: {}\n", x.wait_reason));
        }
        if !x.goal.is_empty() {
            out.push_str(&format!("  - 完了条件: {}\n", x.goal.replace('\n', " ")));
        }
        if !x.covers.is_empty() {
            out.push_str(&format!(
                "  - 満たす Epic の完了条件: {}\n",
                x.covers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !x.result.is_empty() {
            out.push_str(&format!("  - 結果: {}\n", x.result.replace('\n', " ")));
        }
        if !x.detail.is_empty() {
            out.push_str(&format!("  - 内容: {}\n", x.detail.replace('\n', " ")));
        }
        for (k, v) in x.handoff.fields() {
            if !v.trim().is_empty() {
                out.push_str(&format!("  - {k}: {}\n", v.trim().replace('\n', " ")));
            }
        }
    }
    let artifacts = board.list_artifacts(id).map_err(e)?;
    if !artifacts.is_empty() {
        out.push_str("\n## 成果物\n");
        for a in &artifacts {
            out.push_str(&format!("- [{}] {}", a.kind.label(), a.location));
            if let Some(n) = a.task_seq {
                out.push_str(&format!("（Task #{}.{n}）", t.id));
            }
            if !a.note.is_empty() {
                out.push_str(&format!(" — {}", a.note.replace('\n', " ")));
            }
            out.push('\n');
        }
    }
    let reviews = board.list_reviews(id).map_err(e)?;
    if !reviews.is_empty() {
        out.push_str("\n## レビュー依頼（新しい順）\n");
        for r in reviews.iter().take(10) {
            out.push_str(&review_line(r));
        }
    }
    if !t.handoff.is_empty() {
        out.push_str(&format!(
            "\n## 再開のための情報（handoff）\n{}\n",
            t.handoff.render()
        ));
    }
    out.push_str("\n## やり取り\n");
    for m in board.messages_for_epic(id).map_err(e)? {
        out.push_str(&format!(
            "- msg #{} [{}] {}: {}\n",
            m.id,
            m.kind.label(),
            m.author,
            m.body
        ));
    }
    Ok(out)
}

fn stack(board: &Board) -> Result<String, String> {
    let changes = board.list_changes().map_err(e)?;
    let mut bundles = board.list_bundles().map_err(e)?;
    bundles.sort_by_key(|b| b.id);
    let change_line = |c: &Change| {
        let conflict = c
            .conflict
            .as_deref()
            .map(|x| format!(" ⚠ 衝突: {x}"))
            .unwrap_or_default();
        format!(
            "change #{} [{}] {} ({}repo {}, branch {}){}",
            c.id,
            c.state.label(),
            c.title,
            c.epic_id
                .map(|t| format!("epic #{t}, "))
                .unwrap_or_default(),
            c.repo,
            c.branch,
            conflict
        )
    };
    // Bundle を先に、含まれる Change をその下に入れ子にして並べる
    let mut out = String::from("## Bundle（PR・マージの単位。含まれる Change を下に並べる）\n");
    if bundles.is_empty() {
        out.push_str("- （まだありません）\n");
    }
    for b in &bundles {
        let failure = match (b.state, b.failure) {
            (BundleState::Failed, Some(f)) => format!(" 失敗の理由={}", f.label()),
            (_, Some(f)) => format!(" 前回の失敗の理由={}", f.label()),
            _ => String::new(),
        };
        out.push_str(&format!(
            "- bundle #{} [{}] {} mode={} branch={}{failure}\n",
            b.id,
            b.state.label(),
            b.title,
            b.mode.as_str(),
            b.branch.as_deref().unwrap_or("-"),
        ));
        for id in &b.change_ids {
            match changes.iter().find(|c| c.id == *id) {
                Some(c) => out.push_str(&format!("  - {}\n", change_line(c))),
                None => out.push_str(&format!("  - change #{id}（見つかりません）\n")),
            }
        }
        if let (BundleState::Failed, Some(r)) = (b.state, &b.result) {
            out.push_str(&format!("  結果: {r}\n"));
        }
    }
    out.push_str("\n## Change（Epic の成果。所属する Bundle を bundles= に示す）\n");
    for c in &changes {
        let mut in_bundles: Vec<String> = bundles
            .iter()
            .filter(|b| b.change_ids.contains(&c.id))
            .map(|b| format!("#{}", b.id))
            .collect();
        if in_bundles.is_empty() {
            in_bundles.push("なし".into());
        }
        out.push_str(&format!(
            "- {} bundles={}\n",
            change_line(c),
            in_bundles.join(",")
        ));
    }
    let mut repos: Vec<String> = changes.iter().map(|c| c.repo.clone()).collect();
    repos.sort();
    repos.dedup();
    out.push_str("\n## 基準のブランチ（mode=merge のマージ先）\n");
    for r in repos {
        let base = board
            .get_meta(&format!("stack.base:{r}"))
            .map_err(e)?
            .unwrap_or_else(|| "?".into());
        out.push_str(&format!("- {r}: {base}\n"));
    }
    Ok(out)
}
