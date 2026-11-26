//! アカウントをまたいで共有するフィーチャーブランチの木（specs/ccc2/feature-branches.md 12 章）。
//!
//! git の共通のディレクトリの下の `.ccc2/shared.json`（`ccc2_stack::SharedFile`）を正とし、
//! 自分の board.db の `features` をそれに合わせる。ブランチの木を変える操作は、すべて
//! [`with_shared`] の中で行う:
//!
//! 1. リポジトリ共通のロック（`.ccc2/lock`）を取る
//! 2. 印を読み、自分の記録を印に合わせる（食い違いは Main session に知らせる）
//! 3. 操作を行う
//! 4. 自分の記録を印に書き戻す（変わったところだけ）
//!
//! 同じスレッドの中で重ねて呼んだときは、外側の呼び出しの中なので何もせずに操作だけを行う。

use ccc2_board::{
    Board, Feature, FeatureKind, FeatureState, MessageKind, NewFeature, NewMessage, Project,
};
use ccc2_stack::{LOCK_WAIT, Repo, SharedBranch, SharedFile};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// ほかの Board が載せ替えの衝突を直しているときに、自分の記録の衝突の印に入れる文の頭。
pub const OTHER_FIX: &str = "ほかのアカウント（Board ";

thread_local! {
    /// このスレッドで印を開いているリポジトリ（重ねて呼んだときに読み直さない）。
    static OPEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn branch_exists(repo: &Repo, b: &str) -> bool {
    repo.try_rev(&format!("refs/heads/{b}")).is_some()
}

/// Project のリポジトリ（git で管理していない・リモートなら None）。
fn repo_of(p: &Project) -> Option<Repo> {
    crate::features::project_repo(p).ok()
}

/// 印を開いて操作を行う（モジュールの説明を参照）。git で管理していない・リモートの Project では操作だけを行う。
/// ロックを取れなければ、操作をせずに Err を返す。
pub fn with_shared<T>(
    board: &Board,
    p: &Project,
    op: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(repo) = repo_of(p) else {
        return op();
    };
    let key = repo.root.display().to_string();
    if OPEN.with(|o| o.borrow().contains(&key)) {
        return op();
    }
    let _lock = repo.lock(LOCK_WAIT).map_err(e)?;
    let mut file = repo.read_shared().map_err(e)?;
    let before = file.clone();
    OPEN.with(|o| o.borrow_mut().insert(key.clone()));
    struct Close(String);
    impl Drop for Close {
        fn drop(&mut self) {
            OPEN.with(|o| o.borrow_mut().remove(&self.0));
        }
    }
    let _close = Close(key);
    let known = sync_in(board, p, &repo, &mut file)?;
    let out = op();
    let p = board.get_project(p.id).map_err(e)?;
    sync_out(board, &p, &repo, &mut file, &known)?;
    if file != before {
        repo.write_shared(&file).map_err(e)?;
    }
    out
}

/// 印を読んで自分の記録に合わせ、書き戻す（起動のときと見回りで呼ぶ）。
pub fn sync(board: &Board, p: &Project) -> Result<(), String> {
    with_shared(board, p, || Ok(()))
}

fn state_str(s: FeatureState) -> &'static str {
    s.as_str()
}

fn other_fix_text(board_id: &str) -> String {
    format!("{OTHER_FIX}{board_id}）が載せ替えの衝突を直しています")
}

/// 自分の記録から作った印（作った Board・時刻は除く）。
/// 分岐元は、印に書ける名前（`known_parent`: git にある・すでに印にある）だけ。書けなければ default の下とみなす（None）
fn entry_of(
    board: &Board,
    f: &Feature,
    old: Option<&SharedBranch>,
    my: &str,
    known_parent: &dyn Fn(&str) -> bool,
) -> Result<SharedBranch, String> {
    let parent = match f.parent_id {
        Some(id) => Some(board.get_feature(id).map_err(e)?.name).filter(|n| known_parent(n)),
        None => None,
    };
    let restack_by = match &f.conflict {
        Some(c) if c.starts_with(OTHER_FIX) => old.and_then(|o| o.restack_by.clone()),
        Some(_) => Some(my.to_string()),
        None => None,
    };
    Ok(SharedBranch {
        parent,
        fork: f.fork_rev.clone(),
        state: state_str(f.state).into(),
        pr_number: f.pr_number,
        canceled_from: f.canceled_from.clone(),
        restack_by,
        by: old.map(|o| o.by.clone()).unwrap_or_else(|| my.to_string()),
        updated_at: old.map(|o| o.updated_at).unwrap_or_default(),
    })
}

/// 作った Board・時刻を除いて同じか。
fn same(a: &SharedBranch, b: &SharedBranch) -> bool {
    a.parent == b.parent
        && a.fork == b.fork
        && a.state == b.state
        && a.pr_number == b.pr_number
        && a.canceled_from == b.canceled_from
        && a.restack_by == b.restack_by
}

/// 自分の記録を印に合わせる。合わせた後に記録のあるブランチの名前（書き戻すときに、消えたものを印から外すため）を返す。
fn sync_in(
    board: &Board,
    p: &Project,
    repo: &Repo,
    file: &mut SharedFile,
) -> Result<BTreeSet<String>, String> {
    let my = board.board_id().map_err(e)?;
    let root = repo.root.display().to_string();
    let mut notes: Vec<String> = vec![];
    let short = |r: &Option<String>| {
        r.as_deref()
            .map(|s| s[..s.len().min(10)].to_string())
            .unwrap_or_else(|| "-".into())
    };

    // 1. default ブランチ（印にあり git にもあれば、それを正とする）
    let mut p = p.clone();
    if let Some(d) = file.branches.default.clone()
        && branch_exists(repo, &d)
        && p.trunk.as_deref() != Some(d.as_str())
    {
        board
            .set_project_branching(
                p.id,
                Some(&d),
                p.trunk_merge,
                p.pr_merge_method,
                &p.merge_test,
            )
            .map_err(e)?;
        notes.push(format!(
            "default ブランチを {} から {d} に直しました",
            p.trunk.as_deref().unwrap_or("（未設定）")
        ));
        p = board.get_project(p.id).map_err(e)?;
    }
    let trunk_name = crate::features::trunk_name(&p, repo);
    // 幹の記録（同じ名前のフィーチャーブランチの記録があれば、それを幹にする）
    let trunk = match board.project_feature(p.id, &trunk_name).map_err(e)? {
        Some(f) if f.kind != FeatureKind::Trunk => {
            board
                .set_feature_kind(f.id, FeatureKind::Trunk)
                .map_err(e)?;
            notes.push(format!("{trunk_name} を default ブランチの記録にしました"));
            board.get_feature(f.id).map_err(e)?
        }
        Some(f) => f,
        None => crate::features::ensure_trunk(board, &p)?,
    };

    // 2. 印にあるフィーチャーブランチ（分岐元から先に。分岐元が分からなければ default の下）
    let items: BTreeMap<String, SharedBranch> = file.branches.items.clone();
    let mut pending: Vec<&String> = items.keys().collect();
    let mut merged_now: Vec<(i64, Vec<i64>)> = vec![];
    while !pending.is_empty() {
        let mut next = vec![];
        let mut progressed = false;
        for name in pending {
            let sb = &items[name];
            // 分岐元が印にあって、まだ自分の記録に無ければ後回し
            if let Some(par) = &sb.parent
                && par != &trunk_name
                && items.contains_key(par)
                && board.project_feature(p.id, par).map_err(e)?.is_none()
            {
                next.push(name);
                continue;
            }
            progressed = true;
            let parent_id = match &sb.parent {
                Some(par) => board
                    .project_feature(p.id, par)
                    .map_err(e)?
                    .map(|f| f.id)
                    .unwrap_or(trunk.id),
                None => trunk.id,
            };
            let state = FeatureState::parse(&sb.state).unwrap_or(FeatureState::Open);
            // 記録を探す（名前が変わった〔削除で canceled/… にした・戻した〕ものも）
            let mut found = board.project_feature(p.id, name).map_err(e)?;
            if found.is_none()
                && let Some(orig) = &sb.canceled_from
                && let Some(f) = board.project_feature(p.id, orig).map_err(e)?
                && !items.contains_key(orig)
            {
                board.rename_feature(f.id, name, Some(orig)).map_err(e)?;
                notes.push(format!("{orig} を削除し、{name} に名前を変えました"));
                found = Some(board.get_feature(f.id).map_err(e)?);
            }
            if found.is_none()
                && let Some(f) = board
                    .project_features(p.id)
                    .map_err(e)?
                    .into_iter()
                    .find(|f| f.canceled_from.as_deref() == Some(name.as_str()))
                && !items.contains_key(&f.name)
            {
                board.rename_feature(f.id, name, None).map_err(e)?;
                notes.push(format!("{} を {name} に戻しました", f.name));
                found = Some(board.get_feature(f.id).map_err(e)?);
            }
            let Some(f) = found else {
                let f = board
                    .add_feature(&NewFeature {
                        project_id: Some(p.id),
                        repo: root.clone(),
                        name: name.clone(),
                        kind: Some(FeatureKind::Feature),
                        parent_id: Some(parent_id),
                        fork_rev: sb.fork.clone(),
                        state: Some(state),
                    })
                    .map_err(e)?;
                if sb.pr_number.is_some() {
                    board.set_feature_pr_number(f.id, sb.pr_number).map_err(e)?;
                }
                if sb.canceled_from.is_some() {
                    board
                        .rename_feature(f.id, name, sb.canceled_from.as_deref())
                        .map_err(e)?;
                }
                if let Some(b) = sb.restack_by.as_deref().filter(|b| *b != my) {
                    board
                        .set_feature_conflict(f.id, Some(&other_fix_text(b)))
                        .map_err(e)?;
                }
                notes.push(format!(
                    "{name}（{}・分岐元 {}）を足しました",
                    state.label(),
                    sb.parent.as_deref().unwrap_or(&trunk_name)
                ));
                continue;
            };
            if f.kind == FeatureKind::Trunk {
                board
                    .set_feature_kind(f.id, FeatureKind::Feature)
                    .map_err(e)?;
                notes.push(format!(
                    "{name} を default ブランチからフィーチャーブランチに直しました"
                ));
            }
            if f.parent_id != Some(parent_id) || f.fork_rev != sb.fork {
                let fork = sb.fork.clone().or(f.fork_rev.clone()).unwrap_or_default();
                board
                    .set_feature_fork(f.id, Some(parent_id), &fork)
                    .map_err(e)?;
                if f.parent_id != Some(parent_id) {
                    let old = f
                        .parent_id
                        .and_then(|id| board.get_feature(id).ok())
                        .map(|x| x.name)
                        .unwrap_or_else(|| "-".into());
                    notes.push(format!(
                        "{name} の分岐元を {old} から {} に直しました",
                        sb.parent.as_deref().unwrap_or(&trunk_name)
                    ));
                } else {
                    notes.push(format!(
                        "{name} の分岐の時点を {} から {} に直しました",
                        short(&f.fork_rev),
                        short(&sb.fork)
                    ));
                }
            }
            if f.state != state {
                if state == FeatureState::Merged {
                    // マージ済みにした Board とは別に、自分の Epic・成果を後継へ付け替える（下で）
                    let kids: Vec<i64> = board
                        .list_features()
                        .map_err(e)?
                        .into_iter()
                        .filter(|c| c.parent_id == Some(f.id) && !c.state.is_finished())
                        .map(|c| c.id)
                        .collect();
                    merged_now.push((f.id, kids));
                }
                board.set_feature_state_raw(f.id, state).map_err(e)?;
                notes.push(format!(
                    "{name} の状態を{}から{}に直しました",
                    f.state.label(),
                    state.label()
                ));
            }
            if f.pr_number != sb.pr_number {
                board.set_feature_pr_number(f.id, sb.pr_number).map_err(e)?;
                notes.push(format!(
                    "{name} の PR を {} にしました",
                    sb.pr_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "なし".into())
                ));
            }
            if f.canceled_from != sb.canceled_from {
                board
                    .rename_feature(f.id, name, sb.canceled_from.as_deref())
                    .map_err(e)?;
            }
            // 載せ替えの衝突を直している Board
            let other = sb.restack_by.as_deref().filter(|b| *b != my);
            match (other, &f.conflict) {
                (Some(b), None) => {
                    board
                        .set_feature_conflict(f.id, Some(&other_fix_text(b)))
                        .map_err(e)?;
                }
                (None, Some(c)) if c.starts_with(OTHER_FIX) => {
                    board.set_feature_conflict(f.id, None).map_err(e)?;
                }
                _ => {}
            }
        }
        if !progressed {
            // 分岐元が循環している（壊れた印）。残りは default の下に置くために、分岐元を無視して進める
            for name in &next {
                notes.push(format!(
                    "{name} の分岐元 {} が分からないので、印のまま取り込めませんでした",
                    items[*name].parent.as_deref().unwrap_or("-")
                ));
            }
            break;
        }
        pending = next;
    }

    // 3. ほかの Board がマージ済みにしたブランチに当たっている、自分の Epic・成果を後継へ付け替える
    for (id, kids) in merged_now {
        let f = board.get_feature(id).map_err(e)?;
        let succ = if kids.len() == 1 {
            Some(board.get_feature(kids[0]).map_err(e)?)
        } else {
            None
        };
        let (es, cs) = crate::features::targeting_ids(board, &f.name)?;
        if es.is_empty() && cs.is_empty() {
            continue;
        }
        match succ {
            Some(s) => {
                board.retarget(&f.name, &s.name).map_err(e)?;
                notes.push(format!(
                    "マージ済みの {} に当たっていた Epic・成果を {} に付け替えました",
                    f.name, s.name
                ));
            }
            None => notes.push(format!(
                "マージ済みの {} に Epic・成果が残っています。後継のブランチを選んで feature_update(feature={}, state=merged, successor=…) で付け替えてください",
                f.name, f.name
            )),
        }
    }

    // 4. 古い default の記録（今の default でない幹の記録）
    for f in board.project_features(p.id).map_err(e)? {
        if f.kind != FeatureKind::Trunk || f.name == trunk_name {
            continue;
        }
        if branch_exists(repo, &f.name) {
            // git にあるなら、default の下のフィーチャーブランチにする（印に書き戻す）
            let fork = repo.merge_base(&trunk_name, &f.name).unwrap_or_default();
            board
                .set_feature_kind(f.id, FeatureKind::Feature)
                .map_err(e)?;
            board
                .set_feature_fork(f.id, Some(trunk.id), &fork)
                .map_err(e)?;
            notes.push(format!(
                "古い default の記録 {} を、{trunk_name} から分かれたフィーチャーブランチにしました",
                f.name
            ));
        } else {
            let key = format!("features.stale_trunk:{}", f.id);
            if board.get_meta(&key).map_err(e)?.is_none() {
                board.set_meta(&key, "1").map_err(e)?;
                notes.push(format!(
                    "default ブランチの記録 {} は git にありません（今の default は {trunk_name}）。feature_update(feature={}, state=forget) か画面の「登録を外す」で外せます",
                    f.name, f.name
                ));
            }
        }
    }

    if !notes.is_empty() {
        let path = repo
            .shared_path()
            .map(|x| x.display().to_string())
            .unwrap_or_default();
        board
            .add_message(&NewMessage {
                epic_id: None,
                kind: MessageKind::System,
                author: "ccc".into(),
                body: format!(
                    "Project {} のブランチの木を、アカウント共通の印（{path}）に合わせて直しました: {}",
                    p.name,
                    notes.join("。")
                ),
                reference: Some(format!("feature:{}", trunk.id)),
                notify_main: true,
            })
            .map_err(e)?;
    }
    Ok(board
        .project_features(p.id)
        .map_err(e)?
        .into_iter()
        .map(|f| f.name)
        .collect())
}

/// 自分の記録を印に書き戻す（変わったところだけ）。
fn sync_out(
    board: &Board,
    p: &Project,
    repo: &Repo,
    file: &mut SharedFile,
    known: &BTreeSet<String>,
) -> Result<(), String> {
    let my = board.board_id().map_err(e)?;
    // default は git にあるものだけを書く
    if let Some(t) = &p.trunk
        && branch_exists(repo, t)
        && file.branches.default.as_deref() != Some(t.as_str())
    {
        file.branches.default = Some(t.clone());
    }
    let rows: Vec<Feature> = board
        .project_features(p.id)
        .map_err(e)?
        .into_iter()
        .filter(|f| f.kind == FeatureKind::Feature)
        .collect();
    let now = ccc2_board::now_ms();
    let names: HashSet<&str> = rows.iter().map(|f| f.name.as_str()).collect();
    let listed: HashSet<String> = file.branches.items.keys().cloned().collect();
    let default = file.branches.default.clone();
    let known_parent =
        |n: &str| listed.contains(n) || default.as_deref() == Some(n) || branch_exists(repo, n);
    for f in &rows {
        let old = file.branches.items.get(&f.name);
        let entry = entry_of(board, f, old, &my, &known_parent)?;
        match old {
            Some(o) if same(o, &entry) => {}
            Some(_) => {
                file.branches.items.insert(
                    f.name.clone(),
                    SharedBranch {
                        updated_at: now,
                        ..entry
                    },
                );
            }
            // 印に無いものは、git にあるときだけ足す
            None if branch_exists(repo, &f.name) => {
                file.branches.items.insert(
                    f.name.clone(),
                    SharedBranch {
                        updated_at: now,
                        by: my.clone(),
                        ..entry
                    },
                );
            }
            None => {}
        }
    }
    // 合わせた後にあったのに、操作で無くなった（登録を外した・名前を変えた）ものを外す。
    // 幹になったもの（名前が default）も外す
    let gone: Vec<String> = file
        .branches
        .items
        .keys()
        .filter(|n| {
            (known.contains(*n) && !names.contains(n.as_str()))
                || file.branches.default.as_deref() == Some(n.as_str())
        })
        .cloned()
        .collect();
    for n in gone {
        file.branches.items.remove(&n);
    }
    Ok(())
}
