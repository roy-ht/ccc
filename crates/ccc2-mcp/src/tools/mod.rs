//! エージェントに渡す道具（Main session 用と Epic Agent 用）。

mod args;
mod format;
mod main;
mod schema;
mod worker;

pub(crate) use args::{arg_criteria, arg_i64, arg_str, opt_str};
pub(crate) use format::{View, epic_detail, overview};
pub(crate) use main::create_in_project;
pub use schema::list;
pub(crate) use schema::{criteria_schema, tool};

use ccc2_board::{Board, Message, MessageKind, NewMessage};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// この会話（MCP サーバーの起動 1 回）で Main session に既に返したもの。
/// 同じ内容を何度も返さないために使う（サーバーは会話ごとに起動するので、起動し直すと空から始まる）。
#[derive(Default)]
pub struct Seen {
    /// Epic ごとに、epic_get で返したやり取りの最後の番号
    epic_messages: Mutex<HashMap<i64, i64>>,
    /// Project ごとに、project_focus で全文を返した追加の指示の指紋
    instructions: Mutex<HashMap<i64, u64>>,
}

impl Seen {
    /// 前に epic_get で返したやり取りの最後の番号を返し、`last` に置き換える。
    pub(crate) fn swap_epic_messages(&self, epic_id: i64, last: i64) -> Option<i64> {
        let mut m = self.epic_messages.lock().unwrap();
        let prev = m.get(&epic_id).copied();
        m.insert(epic_id, last.max(prev.unwrap_or(0)));
        prev
    }

    /// Project の追加の指示を、この会話で初めて返すか前に返した後に変わったなら true（覚え直す）。
    pub(crate) fn instructions_changed(&self, project_id: i64, text: &str) -> bool {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let fp = h.finish();
        self.instructions.lock().unwrap().insert(project_id, fp) != Some(fp)
    }
}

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
                 Epic は基準のブランチ（worktree の分岐元であり、mode=merge のマージ先・PR 用ブランチの分岐元）を持ちます。既定は Epic を作ったときの本体の今のブランチです。人間が「feat/xxx 上で作業して」などとブランチを指定したら、epic_create の branch にそのブランチの名前を渡してください。基準のブランチが違う Change は同じ Bundle に入れられません。\
                 Epic の分け方・まとめ方は決まりごと（rules）に従ってください。作業中の Epic には epic_instruct で指示し、criterion_add で完了条件を足せます。\
                 Epic には Epic Agent が 1 体付き、Epic の中の作業（Task）への分け方と進め方は Epic Agent が決めます。Task はそれぞれ完了条件を持ち、Epic は Task がすべて終わったら完了です。あなたは Epic の管理・Task の状況の確認・指示を受け持ちます。\
                 Epic Agent が完了を報告したら、完了条件ごとの結果と成果を確認して epic_close で閉じてください（閉じると変更スタックに積まれます）。満たしていない条件は、見送る理由を書けば閉じられます。閉じた後でも epic_reopen で開き直せます。失敗・中止した Epic は epic_retry でやり直せます（同じ番号・worktree・ブランチのまま、終わった Task は終わったままで、Epic Agent が止まった箇所を調べてから続けます。新しい Epic を作り直す前に、まずやり直しを考えてください。worktree を片付けた Epic はやり直せません）。\
                 Epic Agent とは直接話さず、Task Board を介してやり取りします。[ccc] で始まる入力は Task Board からの知らせです。\
                 Epic Agent から人間へのレビュー依頼が届いたら、人間に伝えてください（ccc2 の画面に URL・ファイル・Diff へのリンクと、結果を返すボタンが出ています。Diff の依頼は画面の Diff の窓で行ごとにコメントを付けて返せます）。人間がこの会話で結果を言ったときだけ review_resolve で返します（行についての指摘があれば line_comments に入れます）。あなたの判断で承認してはいけません。人間が画面で先に返した依頼は、もう返せません。\
                 変更スタックは片付けておきます。すでに同じ内容が基準のブランチに取り込まれている古い Change や、要らなくなった Change は、change_drop で理由を書いて取り下げてください（ブランチは残ります）。取り込み済みと判定されない古い Change が衝突のまま残ると、後に積んだ Change が統合ツリーに入れず衝突扱いになります。\
                 Epic の Change が取り込み済み（または取り下げ）になり Bundle も終わってから 3 日たつと、ccc2 がその Epic のブランチと worktree を自動で片付け、消したブランチの名前と先頭のコミットを知らせます（片付けた Epic は開き直し・やり直しできません。間違って消したときは、人間に `git branch <ブランチ> <コミット>` で戻せることを伝えます）。Project の設定で切れます。\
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
                 サブエージェントを isolation: worktree で動かしたら、成果を取り込んだ後、Epic を終える前にその worktree をブランチごと消してください。\
                 区切りでは epic_handoff に、作業を再開するのに必要十分な情報（済んだこと・次にやること・注意点・未解決）を書き残してください。\
                 作ったもの（ファイル・生成データの場所・PR など）は artifact_add で記録します。\
                 人間に見てもらう必要があるとき（指示でレビューを求められたときや、見た目・文章など人間の判断が要るとき）は review_request で依頼します。web で見せるならサービスを 127.0.0.1 でバックグラウンドに起動して URL を、ファイルで見せるならその場所を渡します。既存のファイルへの変更（文書の書き直し・設定の変更など）を「この変更でよいか」見てほしいときは kind=diff で、変えたファイルを渡します（基準は既定で Epic のブランチの分岐元。base / head でコミットの範囲も指定できます）。人間は画面の Diff で行ごとにコメントを付けて、承認か修正を求めるを返します。結果（判断・全体のコメント・行ごとのコメント〔ファイル:行〕）が届いたら、行ごとのコメントに沿って直し、もう一度見てほしければ依頼し直します。結果は入力として届きます。待つ間はほかの Task を進めてよく、web のサービスは結果が届くまで止めないでください。\
                 区切りで report_progress、終わったら report_done（完了条件ごとに満たしたかと根拠を書く。報告するだけで、閉じるのは Main session）、続けられなければ report_failed、判断に迷ったら ask を使ってください。完了条件そのものを変えたいときも ask で相談します。\
                 ただし手動の Epic（my_epic に「種類: 手動の Epic」とある）では、人間の指示を待って人間と対話しながら進め、人間と合意したタイトル・目的・完了条件を epic_define で書きます（推測で書かない）。"
            }
        }
    }
}

pub(crate) fn e(err: ccc2_board::Error) -> String {
    err.to_string()
}

/// Task Board への書き込みをまとめる。`f` が途中で失敗したら、それまでの書き込みも取り消す
/// （Epic が閉じかけ・報告しかけのまま残らないようにする）。返す文は `f` のものをそのまま返す。
fn atomic<T>(board: &Board, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Failed(String);
    impl From<ccc2_board::Error> for Failed {
        fn from(err: ccc2_board::Error) -> Self {
            Failed(e(err))
        }
    }
    board
        .transaction(|| f().map_err(Failed))
        .map_err(|Failed(m)| m)
}

/// やり取りに書く（参照なし。Main session には知らせない）。
fn record(
    board: &Board,
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
) -> Result<Message, String> {
    record_ref(board, epic, kind, author, body, None)
}

/// やり取りに、参照（`task:3.1`・`msg:5` など）を付けて書く（Main session には知らせない）。
fn record_ref(
    board: &Board,
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
    reference: Option<String>,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: epic,
            kind,
            author: author.into(),
            body: body.into(),
            reference,
            notify_main: false,
        })
        .map_err(e)
}

/// やり取りに書き、Main session に知らせる（Epic Agent の報告・相談）。
fn report_to_main(
    board: &Board,
    epic_id: i64,
    kind: MessageKind,
    author: &str,
    body: &str,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: Some(epic_id),
            kind,
            author: author.into(),
            body: body.into(),
            reference: None,
            notify_main: true,
        })
        .map_err(e)
}

pub fn call(
    board: &Board,
    seen: &Seen,
    role: &Role,
    name: &str,
    args: &Value,
) -> Result<String, String> {
    let author = role.author();
    let author = author.as_str();
    match (role, name) {
        (Role::Main, "project_list") => format::projects(board),
        (Role::Main, "project_focus") => main::project_focus(board, seen, args),
        (Role::Main, "board_overview") => format::overview_with(board, args),
        (Role::Main, "epic_get") => main::epic_get(board, seen, args),
        (Role::Main, "epic_create") => main::epic_create(board, args, author),
        (Role::Main, "epic_update") => main::epic_update(board, args, author),
        (Role::Main, "criterion_add") => main::criterion_add(board, args, author),
        (Role::Main, "epic_instruct") => main::epic_instruct(board, args, author),
        (Role::Main, "epic_close") => main::epic_close(board, args, author),
        (Role::Main, "epic_reopen") => main::epic_reopen(board, args, author),
        (Role::Main, "epic_retry") => main::epic_retry(board, args, author),
        (Role::Main, "task_add") => main::task_add(board, args, author),
        (Role::Main, "epic_cancel") => main::epic_cancel(board, args, author),
        (Role::Main, "answer") => main::answer(board, args, author),
        (Role::Main, "note") => main::note(board, args, author),
        (Role::Main, "review_resolve") => main::review_resolve(board, args, author),
        (Role::Main, "stack_status") => format::stack(board, args),
        (Role::Main, "change_resolve") => main::change_resolve(board, args, author),
        (Role::Main, "change_drop") => main::change_drop(board, args, author),
        (Role::Main, "project_cleanup") => main::project_cleanup(board, args),
        (Role::Main, "worktree_cleanup") => main::worktree_cleanup(board, args),
        (Role::Main, "bundle_retry") => main::bundle_retry(board, args, author),
        (Role::Main, "bundle_propose") => main::bundle_propose(board, args, author),
        (Role::Worker { epic_id }, "my_epic") => {
            format::epic_detail(board, *epic_id, format::View::Full, None)
        }
        (Role::Worker { epic_id }, "task_add") => worker::task_add(board, *epic_id, args, author),
        (Role::Worker { epic_id }, "task_update") => worker::task_update(board, *epic_id, args),
        (Role::Worker { epic_id }, "epic_handoff") => worker::epic_handoff(board, *epic_id, args),
        (Role::Worker { epic_id }, "artifact_add") => {
            worker::artifact_add(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "review_request") => {
            worker::review_request(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "change_checkpoint") => {
            worker::change_checkpoint(board, *epic_id, args)
        }
        (Role::Worker { epic_id }, "report_progress") => {
            worker::report_progress(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "epic_define") => {
            worker::epic_define(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "report_done") => {
            worker::report_done(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "report_failed") => {
            worker::report_failed(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "ask") => worker::ask(board, *epic_id, args, author),
        _ => Err(format!("この役割では使えない道具です: {name}")),
    }
}
