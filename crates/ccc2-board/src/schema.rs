use crate::migrate::Layout;

/// Task Board の作り。版 6 を基準に固定し、それより後の変更は `steps` に足す（migrate.rs の決まり）。
pub(crate) const LAYOUT: Layout = Layout {
    name: "Task Board",
    base_version: 6,
    base: BASE,
    steps: &[
        // 7: Bundle を承認したときに行うこと（pr: PR 用ブランチを作る / merge: 分岐元のブランチへマージする）
        "ALTER TABLE bundles ADD COLUMN mode TEXT NOT NULL DEFAULT 'pr';",
        // 8: Task の完了条件（goal）・確かめた結果（result）・その Task で満たす Epic の完了条件の番号（covers。JSON 配列）
        "ALTER TABLE tasks ADD COLUMN goal TEXT NOT NULL DEFAULT '';
         ALTER TABLE tasks ADD COLUMN result TEXT NOT NULL DEFAULT '';
         ALTER TABLE tasks ADD COLUMN covers TEXT NOT NULL DEFAULT '[]';",
        // 9: 失敗・中止した Epic をやり直したときに、起こし直す Epic Agent へ起動時の入力で渡す説明
        //    （元の状態・その理由・やり直しの理由と追加の指示。渡したら NULL）
        "ALTER TABLE epics ADD COLUMN retry_brief TEXT;",
        // 10: Bundle が失敗した理由の種類（conflict: 衝突 / dirty: 未コミットの変更 / other: その他）。
        //     成功したら NULL に戻す。再挑戦の間は前回の理由として残す
        "ALTER TABLE bundles ADD COLUMN failure TEXT;",
        // 11: Project の「片付けで消してよいもの」（worktree の中のパターン。JSON 配列。既定は空）
        "ALTER TABLE projects ADD COLUMN cleanup TEXT NOT NULL DEFAULT '[]';",
        // 12: Main session の記憶（memory.rs）。rules: このアカウントの決まりごと / memos: 短期の記憶
        "CREATE TABLE rules (
             id          INTEGER PRIMARY KEY,
             text        TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE TABLE memos (
             id          INTEGER PRIMARY KEY,
             text        TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );",
        // 13: 手動の Epic（人間が画面で Project を選んで作る、白紙の Epic。Epic Agent は人間と対話して進める）
        "ALTER TABLE epics ADD COLUMN manual INTEGER NOT NULL DEFAULT 0;",
        // 14: Diff のレビュー（reviews.kind = 'diff'）。比べる基準・先のコミットと、人間の行ごとのコメント（JSON 配列）
        "ALTER TABLE reviews ADD COLUMN base TEXT;
         ALTER TABLE reviews ADD COLUMN head TEXT;
         ALTER TABLE reviews ADD COLUMN line_comments TEXT NOT NULL DEFAULT '[]';",
        // 15: 人間への通知の台帳（notification.rs）。同じ key の片付いていない行は 1 つだけ。
        //     mac_at / slack_at は通知の先ごとに出した時刻（負なら出さないと決めた印）
        "CREATE TABLE notifications (
             id          INTEGER PRIMARY KEY,
             key         TEXT NOT NULL,
             event       TEXT NOT NULL,
             epic_id     INTEGER,
             bundle_id   INTEGER,
             text        TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             mac_at      INTEGER,
             slack_at    INTEGER,
             resolved_at INTEGER
         );
         CREATE UNIQUE INDEX notifications_open_key ON notifications(key) WHERE resolved_at IS NULL;",
        // 16: Project の「追加の指示」（Markdown。その Project の Epic Agent の役割の説明に足す。既定は空）
        "ALTER TABLE projects ADD COLUMN instructions TEXT NOT NULL DEFAULT '';",
        // 17: Epic・Change ごとの基準のブランチ（分岐元であり、mode=merge のマージ先）。
        //     epics.base_branch: NULL = まだ決めていない（作った直後）/ '' = 前からある Epic（リポジトリの
        //     stack.base:<repo> を受け継ぐ。リポジトリの場所は git で調べるので ccc2 が後で埋める）/ 'HEAD' = ブランチが無い
        //     changes.base_branch: リポジトリの stack.base:<repo> を受け継ぐ（無ければ ''）
        "ALTER TABLE epics ADD COLUMN base_branch TEXT;
         ALTER TABLE changes ADD COLUMN base_branch TEXT NOT NULL DEFAULT '';
         UPDATE changes SET base_branch =
             COALESCE((SELECT value FROM meta WHERE key = 'stack.base:' || changes.repo), '');
         UPDATE epics SET base_branch =
             COALESCE((SELECT c.base_branch FROM changes c
                       WHERE c.epic_id = epics.id AND c.base_branch <> '' ORDER BY c.id LIMIT 1), '');",
        // 18: 取り込み済みの Epic のブランチと worktree の自動の片付け。
        //     epics.branch_removed: 片付けで消したブランチの先頭のコミット（戻すため。消していなければ NULL）
        //     projects.auto_cleanup_off: その Project では自動で片付けない（既定は片付ける）
        "ALTER TABLE epics ADD COLUMN branch_removed TEXT;
         ALTER TABLE projects ADD COLUMN auto_cleanup_off INTEGER NOT NULL DEFAULT 0;",
        // 19: Diff のレビューの範囲。起点・終点をどう決めたか（画面と結果に出す説明）と、
        //     Epic のブランチの分岐元（範囲を絞ったとき、全体の差分に切り替えて見るため）
        "ALTER TABLE reviews ADD COLUMN base_note TEXT;
         ALTER TABLE reviews ADD COLUMN head_note TEXT;
         ALTER TABLE reviews ADD COLUMN fork_base TEXT;",
        // 20: Project を作ったもの（human: 人間が画面で / main: Main session が人間の依頼で project_create で）
        "ALTER TABLE projects ADD COLUMN created_by TEXT NOT NULL DEFAULT 'human';",
        // 21: フィーチャーブランチ（specs/ccc2/feature-branches.md）。Bundle を外し、閉じた Epic は自動で当て先へマージする。
        //     features: Project の幹とフィーチャーブランチ（repo + name で 1 つ。Epic の当て先は epics.base_branch の名前）
        //       kind: trunk / feature、state: open / in_review / merged / abandoned
        //       parent_id: 分岐元（幹は NULL）、fork_rev: 分岐の時点、pr_rev: PR の時点、merged_rev: マージの時点
        //       conflict: 載せ替えの衝突の印、merged_hint: 「マージされたようです」と知らせた先頭のコミット
        //     projects: 幹の名前・幹への直接のマージ（1 = 許す）・PR のマージの方式・マージの前のテスト（default_feature は使わなくなった列。読まない）
        //     epics.hold: 閉じても自動でマージしない（マージの確認待ちにする）/ epics.review_fix: 凍結中のブランチへのレビュー対応
        //     changes.blocked: マージを待っている理由（未コミットの変更・テストの失敗など）/ changes.attempts: 解消の失敗の回数
        //     終わっていない Bundle は却下にし、終わっていない Change は勝手にマージせずマージの確認待ち（held）にする
        "CREATE TABLE features (
             id          INTEGER PRIMARY KEY,
             project_id  INTEGER REFERENCES projects(id),
             repo        TEXT NOT NULL,
             name        TEXT NOT NULL,
             kind        TEXT NOT NULL,
             parent_id   INTEGER REFERENCES features(id),
             fork_rev    TEXT,
             state       TEXT NOT NULL,
             pr_rev      TEXT,
             merged_rev  TEXT,
             pr_url      TEXT,
             pr_number   INTEGER,
             conflict    TEXT,
             merged_hint TEXT,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL,
             UNIQUE(repo, name)
         );
         ALTER TABLE projects ADD COLUMN trunk TEXT;
         ALTER TABLE projects ADD COLUMN trunk_merge INTEGER NOT NULL DEFAULT 1;
         ALTER TABLE projects ADD COLUMN pr_merge_method TEXT NOT NULL DEFAULT 'squash';
         ALTER TABLE projects ADD COLUMN merge_test TEXT NOT NULL DEFAULT '';
         ALTER TABLE projects ADD COLUMN default_feature TEXT;
         ALTER TABLE epics ADD COLUMN hold INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE epics ADD COLUMN review_fix INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE changes ADD COLUMN blocked TEXT;
         ALTER TABLE changes ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
         UPDATE bundles SET state = 'rejected',
             result = COALESCE(result || '。', '') || 'Bundle を外したため却下にしました（フィーチャーブランチへの自動のマージに替わりました）',
             updated_at = CAST(strftime('%s','now') AS INTEGER) * 1000
             WHERE state IN ('proposed', 'approved', 'created', 'failed');
         UPDATE changes SET state = 'held', updated_at = CAST(strftime('%s','now') AS INTEGER) * 1000
             WHERE state IN ('stacked', 'bundled');
         INSERT INTO meta (key, value) VALUES ('features.migrated_notice', '0')
             ON CONFLICT(key) DO NOTHING;",
        // 22: 削除したフィーチャーブランチの元の名前（削除で手元のブランチを canceled/… に付け替えたとき。戻すときに使う）
        "ALTER TABLE features ADD COLUMN canceled_from TEXT;",
        // 23: GitHub の PR 連携（specs/ccc2/github-pr-review.md。github.rs）。トークンは置かない
        //     projects.github: Project の連携の設定（JSON。既定はすべて切る）
        //     pr_reads: ccc2 本体が読んだ PR（フィーチャーブランチごと。data は JSON）
        //     pr_threads: レビューのスレッド（id が ccc2 の中の番号。notified は Main に知らせた時点のコメントの数）
        //     pr_drafts: 返信・コメント・PR の作成の下書き（state: draft / approved / sent / failed / dropped。
        //       approved にするのは画面の人間の承認だけ）
        "ALTER TABLE projects ADD COLUMN github TEXT NOT NULL DEFAULT '{}';
         CREATE TABLE pr_reads (
             feature_id  INTEGER PRIMARY KEY REFERENCES features(id),
             data        TEXT NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE TABLE pr_threads (
             id          INTEGER PRIMARY KEY,
             feature_id  INTEGER NOT NULL REFERENCES features(id),
             node_id     TEXT NOT NULL,
             path        TEXT NOT NULL,
             line        INTEGER,
             resolved    INTEGER NOT NULL,
             outdated    INTEGER NOT NULL,
             can_reply   INTEGER NOT NULL,
             can_resolve INTEGER NOT NULL,
             diff_hunk   TEXT NOT NULL,
             comments    TEXT NOT NULL,
             notified    INTEGER NOT NULL DEFAULT 0,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL,
             UNIQUE(feature_id, node_id)
         );
         CREATE TABLE pr_drafts (
             id          INTEGER PRIMARY KEY,
             feature_id  INTEGER NOT NULL REFERENCES features(id),
             epic_id     INTEGER,
             kind        TEXT NOT NULL,
             thread_id   INTEGER,
             title       TEXT NOT NULL DEFAULT '',
             body        TEXT NOT NULL,
             resolve     INTEGER NOT NULL DEFAULT 0,
             base        TEXT,
             draft_pr    INTEGER NOT NULL DEFAULT 0,
             state       TEXT NOT NULL,
             result      TEXT,
             author      TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );",
        // 24: 他の人の PR のレビュー用の Epic（specs/ccc2/github-pr-review-others.md。pr_review.rs）
        //     pr_review_targets: Epic と PR の結び付きと取り込んだ中身（state: pending / ready / failed / cleaned）
        //     pr_review_drafts: 全体のコメント・判定・動作確認の結果（state: draft / approved / sent / failed / dropped。
        //       approved にするのは画面の人間の承認だけ）
        //       reviewed_sha: 下書きがどの先頭に対するものか / revisions: 版の記録（JSON: n・sha・changes・at）
        //     pr_review_comments: 行ごとのコメントの下書き（rev: 最後に書いた版）
        "CREATE TABLE pr_review_targets (
             epic_id     INTEGER PRIMARY KEY REFERENCES epics(id),
             project_id  INTEGER NOT NULL,
             number      INTEGER NOT NULL,
             state       TEXT NOT NULL,
             data        TEXT NOT NULL,
             error       TEXT,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE TABLE pr_review_drafts (
             epic_id     INTEGER PRIMARY KEY REFERENCES epics(id),
             body        TEXT NOT NULL,
             event       TEXT,
             verification TEXT NOT NULL,
             append_verification INTEGER NOT NULL DEFAULT 1,
             reviewed_sha TEXT,
             revisions   TEXT NOT NULL DEFAULT '[]',
             state       TEXT NOT NULL,
             result      TEXT,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE TABLE pr_review_comments (
             id          INTEGER PRIMARY KEY,
             epic_id     INTEGER NOT NULL REFERENCES epics(id),
             path        TEXT NOT NULL,
             line        INTEGER NOT NULL,
             side        TEXT NOT NULL,
             start_line  INTEGER,
             body        TEXT NOT NULL,
             author      TEXT NOT NULL,
             rev         INTEGER NOT NULL DEFAULT 1,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );",
        // 25: Main session が人間に出す質問のフォーム（form.rs・docs/ccc2-forms.md）。spec・answer は JSON
        "CREATE TABLE forms (
             id          INTEGER PRIMARY KEY,
             epic_id     INTEGER,
             spec        TEXT NOT NULL,
             state       TEXT NOT NULL,
             answer      TEXT,
             created_at  INTEGER NOT NULL,
             closed_at   INTEGER
         );
         CREATE INDEX forms_state ON forms(state);",
        // 26: 完了の報告で Epic Agent が残した「人間が決めること」（decision.rs）。
        //     kind: choice（決めること）/ unverified（コミットした後に試し直していない直し）
        //     state: open / answered（人間の答えを記録した）/ waived（範囲の外として見送った）
        //     resolution: 人間の答え、または見送る理由（Main session が閉じるときに書く）
        "CREATE TABLE decisions (
             epic_id     INTEGER NOT NULL REFERENCES epics(id),
             seq         INTEGER NOT NULL,
             kind        TEXT NOT NULL,
             text        TEXT NOT NULL,
             options     TEXT NOT NULL DEFAULT '',
             recommend   TEXT NOT NULL DEFAULT '',
             refs        TEXT NOT NULL DEFAULT '',
             state       TEXT NOT NULL DEFAULT 'open',
             resolution  TEXT NOT NULL DEFAULT '',
             created_by  TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL,
             PRIMARY KEY (epic_id, seq)
         );",
        // 27: plugin を入れる・外す依頼（plugins/request.rs・docs/ccc2-plugins.md）。
        //     op: install / remove。state: open / approved / done / failed / rejected / withdrawn
        //     restart: 済んだ後に Main session を起動し直すかの答え（'' / asked / now / later）
        "CREATE TABLE plugin_requests (
             id          INTEGER PRIMARY KEY,
             op          TEXT NOT NULL,
             plugin      TEXT NOT NULL,
             target      TEXT NOT NULL DEFAULT '',
             reason      TEXT NOT NULL DEFAULT '',
             source      TEXT NOT NULL DEFAULT '',
             detail      TEXT NOT NULL DEFAULT '',
             state       TEXT NOT NULL,
             result      TEXT NOT NULL DEFAULT '',
             restart     TEXT NOT NULL DEFAULT '',
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE INDEX plugin_requests_state ON plugin_requests(state);",
        // 28: PR の下書きに添付する画像（pr_assets.rs・docs/ccc2-github-pr.md「画像の添付」）
        //     attachments: 添付（JSON の配列。名前・sha256・大きさ・拡張子・元のパス）。写しは board.db の隣の pr-assets/
        //     assets: 上げた結果（JSON。上げ方・ref・コミット・URL。上げる前は NULL）
        "ALTER TABLE pr_drafts ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';
         ALTER TABLE pr_drafts ADD COLUMN assets TEXT;",
        // 29: 送信待ちの印（docs/ccc2-correct-input.md）。human: 人間が入力欄から送った入力（Main session 宛は、
        //     Main が答え終わるまで送らず、送る前なら取り消して入力欄に戻せる）/ urgent: 人間が「今すぐ渡す」を押した
        "ALTER TABLE outbox ADD COLUMN human INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE outbox ADD COLUMN urgent INTEGER NOT NULL DEFAULT 0;",
        // 30: 止まっている間もプロンプトのキャッシュを保つ（docs/ccc2-cache-keepalive.md）。
        //     projects.keepalive_off: その Project の Epic Agent には送らない（既定は送る）
        //     keepalives: 送った記録（agent: main / epic-<ID>、epic_id: Epic Agent なら Epic、
        //       result: sent 送った / failed 送ったのに動かない / expired 60 分を過ぎて諦めた）
        "ALTER TABLE projects ADD COLUMN keepalive_off INTEGER NOT NULL DEFAULT 0;
         CREATE TABLE keepalives (
             id         INTEGER PRIMARY KEY,
             agent      TEXT NOT NULL,
             epic_id    INTEGER,
             result     TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE INDEX keepalives_created ON keepalives(created_at);",
        // 31: 「届いていません」と Main session に知らせた時刻（orchestrator/notify.rs の notice_late・
        //     docs/ccc2-auth-retry.md）。知らせていなければ NULL。起動し直しても同じ入力を 2 回知らせないため
        "ALTER TABLE outbox ADD COLUMN late_noticed_at INTEGER;",
        // 32: 実行基盤ごと止まったときに、ccc2 が Epic Agent を自動で起こし直した回数（1 回まで。
        //     orchestrator/epics.rs の watch_epics・docs/ccc2-runtime-missed.md 6 章）
        "ALTER TABLE epics ADD COLUMN auto_resumed INTEGER NOT NULL DEFAULT 0;",
        // 33: 中継が数えたトークン数 × 単価の料金（NULL は未計算。usage.rs の fill_api_costs が埋める）と、
        //     1 時間のキャッシュの書きのトークン数（docs/ccc2-usage-cost.md）
        "ALTER TABLE usage_runs ADD COLUMN api_cost_usd REAL;
         ALTER TABLE usage_runs ADD COLUMN cache_write_1h_tokens INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE usage_daily ADD COLUMN api_cost_usd REAL;
         ALTER TABLE usage_daily ADD COLUMN cache_write_1h_tokens INTEGER NOT NULL DEFAULT 0;",
        // 34: このアカウントの決まりごとの渡す先（main: Main session だけ / all: すべて。claude/rules/ccc2-rules.md に書き出す。
        //     docs/ccc2-profile-skills-design.md 3.2）。前からあるものは今までどおり Main
        "ALTER TABLE rules ADD COLUMN target TEXT NOT NULL DEFAULT 'main';",
        // 35: アカウントの workspace（暗号化した作業の場所）を使う Epic の印（docs/ccc2-secure-workspace.md 7 章）。
        //     印のある Epic の Agent だけに workspace のパスを渡し、sandbox で読み書きを許す
        "ALTER TABLE epics ADD COLUMN workspace INTEGER NOT NULL DEFAULT 0;",
        // 36: 状態の通知（macOS・Slack）の文に Epic の題名を入れない Project の印（docs/ccc2-notifications.md 1.1）。
        //     既定は入れる
        "ALTER TABLE projects ADD COLUMN notify_title_off INTEGER NOT NULL DEFAULT 0;",
    ],
};

pub(crate) const VERSION: i64 = LAYOUT.latest();

/// これより前の版の DB は使い始める前のものなので、開くときに退避して作り直す。
pub(crate) const FIRST_VERSION: i64 = LAYOUT.base_version;

/// Task Board の表（版 6。**書き換えない**。変更は LAYOUT の steps に足す）。
///
/// - epics: 目標の単位。Epic Agent が 1 体付き、専用の worktree とブランチで動く
///   - priority: 起動の順（high / normal / low）
///   - handoff: 再開のための情報（`Handoff` の JSON）
///   - origin_*: アカウント間の依頼を受けて作った Epic の、元のアカウント・Epic・link
///   - worktree_extras: worktree に置いた共有・複製のもの（JSON 配列）
///   - worktree_done: 完了後の worktree の後始末を済ませた
///   - cleanup_requested: 残ったファイルがあっても worktree を片付けるよう頼まれた
///   - change_registered: 成果を変更スタックに積んだ
///   - checkpoint_request: Epic Agent が頼んだ区切りの Change のタイトル（積んだら NULL）
///   - checkpoint_count: 積んだ区切りの数
///   - change_round: 開き直した後、成果を新しい Change として積む回（0 は最初の Change）
///   - remote_notified: リモートでの実行が未対応である旨を知らせた
/// - criteria: Epic の完了条件。状態は open / met / unmet / waived
/// - tasks: Epic の中の作業。番号（seq）は Epic ごとの連番で、「#11.3」のように呼ぶ
/// - artifacts: Epic・Task の成果物
/// - reviews: Epic Agent から人間へのレビュー依頼（web の URL か、ファイルの場所）。Task に結び付く
/// - usage_runs / usage_daily: エージェントの利用量（起動ごと・日ごと）
const BASE: &str = "
CREATE TABLE projects (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    host        TEXT,
    dir         TEXT NOT NULL,
    color       INTEGER NOT NULL,
    shared      TEXT NOT NULL DEFAULT '[]',
    copied      TEXT NOT NULL DEFAULT '[]',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE epics (
    id                 INTEGER PRIMARY KEY,
    title              TEXT NOT NULL,
    goal               TEXT NOT NULL DEFAULT '',
    state              TEXT NOT NULL,
    priority           TEXT NOT NULL DEFAULT 'normal',
    project_id         INTEGER REFERENCES projects(id),
    agent              TEXT,
    session_id         TEXT,
    machine            TEXT,
    cwd                TEXT NOT NULL DEFAULT '',
    base               TEXT,
    depends_on         TEXT NOT NULL DEFAULT '[]',
    permission_mode    TEXT,
    workdir            TEXT,
    branch             TEXT,
    base_rev           TEXT,
    summary            TEXT,
    result_path        TEXT,
    handoff            TEXT NOT NULL DEFAULT '{}',
    origin_account     TEXT,
    origin_epic_id     INTEGER,
    origin_link_id     INTEGER,
    worktree_extras    TEXT NOT NULL DEFAULT '[]',
    worktree_done      INTEGER NOT NULL DEFAULT 0,
    cleanup_requested  INTEGER NOT NULL DEFAULT 0,
    change_registered  INTEGER NOT NULL DEFAULT 0,
    checkpoint_request TEXT,
    checkpoint_count   INTEGER NOT NULL DEFAULT 0,
    change_round       INTEGER NOT NULL DEFAULT 0,
    remote_notified    INTEGER NOT NULL DEFAULT 0,
    created_by         TEXT NOT NULL,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    finished_at        INTEGER
);
CREATE INDEX epics_project ON epics(project_id);
CREATE TABLE criteria (
    epic_id     INTEGER NOT NULL REFERENCES epics(id),
    seq         INTEGER NOT NULL,
    text        TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'open',
    note        TEXT NOT NULL DEFAULT '',
    created_by  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (epic_id, seq)
);
CREATE TABLE tasks (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER NOT NULL REFERENCES epics(id),
    seq         INTEGER NOT NULL,
    title       TEXT NOT NULL,
    detail      TEXT NOT NULL DEFAULT '',
    state       TEXT NOT NULL,
    wait_reason TEXT NOT NULL DEFAULT '',
    assignee    TEXT NOT NULL DEFAULT '',
    handoff     TEXT NOT NULL DEFAULT '{}',
    created_by  TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    UNIQUE(epic_id, seq)
);
CREATE INDEX tasks_epic ON tasks(epic_id);
CREATE TABLE artifacts (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER NOT NULL REFERENCES epics(id),
    task_seq    INTEGER,
    kind        TEXT NOT NULL,
    location    TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT '',
    created_by  TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX artifacts_epic ON artifacts(epic_id);
CREATE TABLE reviews (
    id           INTEGER PRIMARY KEY,
    epic_id      INTEGER NOT NULL REFERENCES epics(id),
    task_seq     INTEGER NOT NULL,
    kind         TEXT NOT NULL,
    url          TEXT,
    files        TEXT NOT NULL DEFAULT '[]',
    note         TEXT NOT NULL DEFAULT '',
    state        TEXT NOT NULL,
    response     TEXT NOT NULL DEFAULT '',
    responded_by TEXT,
    created_by   TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX reviews_epic ON reviews(epic_id);
CREATE TABLE messages (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER REFERENCES epics(id),
    kind        TEXT NOT NULL,
    author      TEXT NOT NULL,
    body        TEXT NOT NULL,
    reference   TEXT,
    notify_main INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE INDEX messages_epic ON messages(epic_id);
CREATE INDEX messages_reference ON messages(reference);
CREATE INDEX messages_notify ON messages(notify_main);
CREATE TABLE outbox (
    id          INTEGER PRIMARY KEY,
    target      TEXT NOT NULL,
    text        TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    dropped     INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    sent_at     INTEGER
);
CREATE TABLE agents (
    name        TEXT PRIMARY KEY,
    role        TEXT NOT NULL,
    epic_id     INTEGER,
    live        INTEGER NOT NULL,
    status      TEXT,
    status_kind TEXT,
    status_msg  TEXT,
    address     TEXT,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE usage_runs (
    id                 INTEGER PRIMARY KEY,
    agent              TEXT NOT NULL,
    epic_id            INTEGER,
    session_id         TEXT,
    model              TEXT,
    started_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    ended_at           INTEGER,
    cost_usd           REAL NOT NULL DEFAULT 0,
    duration_ms        INTEGER NOT NULL DEFAULT 0,
    context_max_pct    REAL,
    input_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens      INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    last_cost_usd      REAL NOT NULL DEFAULT 0,
    last_duration_ms   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX usage_runs_agent ON usage_runs(agent);
CREATE INDEX usage_runs_epic ON usage_runs(epic_id);
CREATE TABLE usage_daily (
    day                TEXT NOT NULL,
    agent              TEXT NOT NULL,
    epic_id            INTEGER,
    cost_usd           REAL NOT NULL DEFAULT 0,
    duration_ms        INTEGER NOT NULL DEFAULT 0,
    input_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens      INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, agent)
);
CREATE TABLE changes (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER REFERENCES epics(id),
    repo        TEXT NOT NULL,
    branch      TEXT NOT NULL,
    base_rev    TEXT NOT NULL,
    head_rev    TEXT NOT NULL,
    change_id   TEXT NOT NULL UNIQUE,
    title       TEXT NOT NULL,
    state       TEXT NOT NULL,
    conflict    TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE bundles (
    id          INTEGER PRIMARY KEY,
    repo        TEXT NOT NULL,
    title       TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT '',
    change_ids  TEXT NOT NULL,
    state       TEXT NOT NULL,
    auto        INTEGER NOT NULL DEFAULT 0,
    branch      TEXT,
    result      TEXT,
    created_by  TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";
